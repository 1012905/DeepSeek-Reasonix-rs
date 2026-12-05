// Offline checks for the DeepSeek Harness plugin bundle in
// `integrations/dsh-plugin`. Nothing here needs a running `dsh` host: the
// manifest, patch syntax, entry paths, and market-index version pin are all
// files on disk. The host-only steps (both components Running, the `reasonix`
// tool appearing in a new session, reject-policy read-only behavior) are
// manual and listed in `docs/DSH.md`.
//
// Run: `node --test tests/dsh-plugin/dsh-plugin.test.mjs`
import assert from "node:assert/strict";
import { readFileSync, existsSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { dirname, join } from "node:path";
import { test } from "node:test";

const here = dirname(fileURLToPath(import.meta.url));
const root = join(here, "..", "..");
const pkgDir = join(root, "integrations", "dsh-plugin");

const readJson = (rel) =>
  JSON.parse(readFileSync(join(pkgDir, rel), "utf8"));

const pkg = readJson("package.json");
const index = readJson("market-index.json");
const patchText = readFileSync(join(pkgDir, "cordis.patch.yml"), "utf8");

// Minimal parser for the bundle's fixed patch shape: one `- insert:` list of
// two map entries, each with an 8-space `config:` map. Enough to hold the
// declared rows to their fields; not a general YAML parser.
function parseBundlePatch(text) {
  assert.ok(!text.includes("\t"), "cordis.patch.yml must not use tabs");
  const lines = text.split(/\r?\n/);
  const insertLines = lines.filter((l) => /^\s*- insert:\s*$/.test(l));
  assert.equal(insertLines.length, 1, "the patch carries one `- insert:` list");

  const entries = [];
  let current = null;
  let inConfig = false;
  for (const line of lines) {
    const entryMatch = line.match(/^    - id:\s*(.+?)\s*$/);
    if (entryMatch) {
      current = { id: unquote(entryMatch[1]), name: null, config: {} };
      entries.push(current);
      inConfig = false;
      continue;
    }
    if (!current) continue;
    const nameMatch = line.match(/^      name:\s*(.+?)\s*$/);
    if (nameMatch) {
      current.name = unquote(nameMatch[1]);
      continue;
    }
    if (/^      config:\s*$/.test(line)) {
      inConfig = true;
      continue;
    }
    const configMatch = line.match(/^        (\w+):\s*(.+?)\s*$/);
    if (inConfig && configMatch) {
      current.config[configMatch[1]] = parseScalar(configMatch[2]);
    }
  }
  return entries;
}

function unquote(value) {
  const m = value.match(/^["'](.*)["']$/);
  return m ? m[1] : value;
}

function parseScalar(value) {
  const trimmed = unquote(value);
  if (/^\[.*\]$/.test(trimmed)) {
    // YAML single-quoted flow list; rewrite to a JSON array before parsing.
    return JSON.parse(trimmed.replace(/'/g, '"'));
  }
  return trimmed;
}

test("package.json: manifest fields, patch entry, and shipped files exist", () => {
  assert.equal(pkg.name, "dsh-plugin-reasonix");
  assert.match(pkg.version, /^\d+\.\d+\.\d+/);
  assert.equal(pkg.license, "GPL-3.0-only");
  assert.ok(pkg.engines?.dsh, "engines.dsh is declared");
  assert.equal(pkg.dsh?.bundle?.patch, "./cordis.patch.yml");
  for (const file of pkg.files ?? []) {
    assert.ok(existsSync(join(pkgDir, file)), `shipped file exists: ${file}`);
  }
  const provider = pkg.dependencies?.["@deepseek-ai/dsh-subagent-acp"];
  assert.equal(provider, pkg.engines.dsh, "provider version equals dsh engine");
});

test("market-index.json: entry matches the package and pins an existing path", () => {
  assert.equal(index.format, 1);
  assert.equal(index.plugins.length, 1);
  const [plugin] = index.plugins;
  const [entry] = plugin.versions;
  assert.equal(plugin.name, pkg.name);
  assert.equal(entry.version, pkg.version);
  assert.deepEqual(entry.engines, { dsh: pkg.engines.dsh });
  assert.equal(entry.source.type, "git");
  assert.equal(entry.source.path, "integrations/dsh-plugin");
  assert.match(entry.source.commit, /^[0-9a-f]{40}$/);
  assert.ok(existsSync(join(root, entry.source.path)), "indexed source path exists");
  assert.ok(plugin.title?.en && plugin.title?.zh);
  assert.ok(plugin.description?.en && plugin.description?.zh);
  assert.equal(plugin.metadata?.category, "agents");
});

test("cordis.patch.yml: two rows, reject policy, and the reasonix tool wiring", () => {
  const rows = parseBundlePatch(patchText);
  assert.equal(rows.length, 2);
  const [providerRow, toolRow] = rows;
  assert.deepEqual(
    rows.map((e) => e.id),
    ["subagent-acp-reasonix", "tool-subagent-reasonix"],
  );

  assert.equal(providerRow.name, "@deepseek-ai/dsh-subagent-acp");
  assert.equal(providerRow.config.providerName, "reasonix");
  assert.equal(providerRow.config.command, "reasonix-rs");
  assert.deepEqual(providerRow.config.args, ["acp"]);
  assert.equal(providerRow.config.permission, "reject");

  assert.equal(toolRow.name, "@deepseek-ai/dsh-tool-subagent");
  assert.equal(toolRow.config.provider, "reasonix");
  assert.equal(toolRow.config.toolName, "reasonix");
  assert.equal(toolRow.config.maxDepth, "provider-managed");
});

test("README.md: documents the install command and the reject policy", () => {
  const readme = readFileSync(join(pkgDir, "README.md"), "utf8");
  assert.match(readme, /dsh plugin[^\n]*add/);
  assert.match(readme, /permission: reject/);
});
