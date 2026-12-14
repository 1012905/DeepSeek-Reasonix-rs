import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { chmodSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const dir = path.dirname(fileURLToPath(import.meta.url));
const indexScript = path.join(dir, "studio-versions-index.sh");
const validator = path.join(dir, "validate-studio-versions-index.mjs");

const REPO = "1012905/DeepSeek-Reasonix-rs";
const CHANNEL = "studio-update-catalog";
const ASSET = "studio-versions.json";
const BASE = `https://github.com/${REPO}/releases/download`;
const PUBLISHED_AT = "2026-12-13T09:08:07Z";

// The published body of one release, in a key order jq must hand back unchanged.
const row = (version, extra = {}) => ({
  publishedAt: `2026-10-3${version.slice(-1)}T00:00:00Z`,
  channel: "stable",
  manifest: `${BASE}/studio-v${version}/latest.json`,
  tag: `studio-v${version}`,
  version: `v${version}`,
  ...extra,
});

const INDEX = {
  schemaVersion: 1,
  updatedAt: "2026-12-01T00:00:00Z",
  versions: [row("2.37.0", { notes: `${BASE}/studio-v2.37.0/notes.md` }), row("2.36.0")],
  withdrawn: [
    {
      ...row("2.36.0"),
      reason: "installer fails its own signature check",
      withdrawnAt: "2026-11-02T00:00:00Z",
    },
    {
      ...row("2.35.0"),
      reason: "blank window on first launch",
      withdrawnAt: "2026-11-01T00:00:00Z",
    },
  ],
};

const GH_STUB = `#!/bin/sh
echo "gh $*" >> "$CALLS"
cmd="$2"
rel="$3"
is_catalog=0
if [ "$rel" = "$CHANNEL" ]; then is_catalog=1; fi
if [ "$is_catalog" = 1 ] && [ -n "$NO_CHANNEL" ]; then
  echo "gh: not found" >&2
  exit 1
fi
want=""
prev=""
for arg in "$@"; do
  if [ "$prev" = "--json" ]; then want="$arg"; fi
  if [ "$prev" = "--dir" ]; then target="$arg"; fi
  prev="$arg"
done
case "$cmd" in
  view)
    if [ "$want" = "assets" ]; then
      if [ -n "$FAIL_ASSETS" ]; then exit 1; fi
      if [ "$is_catalog" = 1 ]; then
        for name in $CATALOG_ASSETS; do printf '%s\\n' "$name"; done
      else
        for name in $TAG_ASSETS; do printf '%s\\n' "$name"; done
      fi
      exit 0
    fi
    if [ "$want" = "publishedAt" ]; then
      printf '%s\\n' "$PUBLISHED_AT"
      exit 0
    fi
    exit 0
    ;;
  download)
    # The script fetches the published body into base/ and re-reads its own upload
    # into verify/, so the target names which read this is.
    case "$target" in
      *verify)
        if [ -n "$FAIL_READBACK" ]; then exit 1; fi
        ;;
      *)
        if [ -n "$FAIL_DOWNLOAD" ]; then exit 1; fi
        ;;
    esac
    cp "$SERVE/$ASSET" "$target/$ASSET"
    exit 0
    ;;
  upload)
    if [ -n "$FAIL_UPLOAD" ]; then exit 1; fi
    cp "$4" "$SERVE/$ASSET"
    exit 0
    ;;
esac
echo "unexpected gh call: $*" >&2
exit 99
`;

/** A channel release whose published asset lives in `$SERVE`, like GitHub's. */
function harness(seedIndex = INDEX, overrides = {}) {
  const root = mkdtempSync(path.join(tmpdir(), "studio-index-"));
  const serve = path.join(root, "serve");
  mkdirSync(serve);
  const calls = path.join(root, "calls");
  writeFileSync(calls, "");
  if (seedIndex !== null) {
    writeFileSync(path.join(serve, ASSET), typeof seedIndex === "string" ? seedIndex : `${JSON.stringify(seedIndex)}\n`);
  }
  const gh = path.join(root, "gh");
  writeFileSync(gh, GH_STUB);
  chmodSync(gh, 0o755);
  const env = {
    ...process.env,
    PATH: `${root}:${process.env.PATH}`,
    CALLS: calls,
    SERVE: serve,
    ASSET,
    CHANNEL,
    GITHUB_REPOSITORY: REPO,
    CATALOG_ASSETS: `latest.json ${ASSET}`,
    TAG_ASSETS: "notes.md",
    PUBLISHED_AT,
    ...overrides,
  };
  const run = (args, input = "") =>
    spawnSync("bash", [indexScript, ...args], { encoding: "utf8", env, input, cwd: path.dirname(dir) });
  return {
    run,
    calls: () => readFileSync(calls, "utf8"),
    body: () => JSON.parse(readFileSync(path.join(serve, ASSET), "utf8")),
    raw: () => readFileSync(path.join(serve, ASSET), "utf8"),
  };
}

const merge = (setup, version = "2.40.0", candidate = "false") =>
  setup.run(["merge", `v${version}`, `studio-v${version}`, candidate], "studio-v2.37.0\nstudio-v2.40.0\n");

test("a merge lists the new release first and keeps the older row untouched", () => {
  const setup = harness();
  const run = merge(setup);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.equal(body.updatedAt, PUBLISHED_AT);
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.40.0", "v2.37.0"]);
  assert.equal(JSON.stringify(body.versions[1]), JSON.stringify(INDEX.versions[0]));
  const added = body.versions[0];
  assert.equal(added.tag, "studio-v2.40.0");
  assert.equal(added.channel, "stable");
  assert.equal(added.publishedAt, PUBLISHED_AT);
  assert.equal(added.manifest, `${BASE}/studio-v2.40.0/latest.json`);
  assert.equal(added.notes, `${BASE}/studio-v2.40.0/notes.md`);
  assert.match(setup.calls(), new RegExp(`upload ${CHANNEL} \\S*${ASSET} --clobber --repo ${REPO.replace("/", "\\/")}`));
});

test("a withdrawn release stays out of the list and keeps its reason", () => {
  const setup = harness();
  assert.equal(merge(setup).status, 0);
  const body = setup.body();
  assert.equal(body.versions.some((entry) => entry.version === "v2.36.0"), false);
  assert.deepEqual(body.withdrawn.map((entry) => entry.version), ["v2.36.0", "v2.35.0"]);
  assert.equal(body.withdrawn[0].reason, "installer fails its own signature check");
});

test("a release with no notes asset is listed without a notes field", () => {
  const setup = harness(INDEX, { TAG_ASSETS: "latest.json" });
  const run = merge(setup);
  assert.equal(run.status, 0, run.stderr);
  assert.equal("notes" in setup.body().versions[0], false);
});

test("the prerelease ranking of the release line is what the index records", () => {
  const setup = harness();
  assert.equal(merge(setup, "2.41.0-alpha.1", "true").status, 0);
  assert.equal(setup.body().versions[0].channel, "candidate");
});

test("an empty channel release starts the index with the one release", () => {
  const setup = harness(INDEX, { CATALOG_ASSETS: "latest.json" });
  assert.equal(merge(setup).status, 0);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.40.0"]);
  assert.equal("withdrawn" in body, false);
});

test("KEEP drops the oldest rows and the withdrawn list still rides along", () => {
  const seed = {
    schemaVersion: 1,
    updatedAt: "2026-12-01T00:00:00Z",
    versions: [row("2.39.0"), row("2.38.0"), row("2.37.0")],
    withdrawn: [{ ...row("2.36.0"), reason: "bad build", withdrawnAt: "2026-11-02T00:00:00Z" }],
  };
  const setup = harness(seed, { KEEP: "2" });
  const run = merge(setup);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.40.0", "v2.39.0"]);
  assert.equal(body.withdrawn[0].version, "v2.36.0");
});

test("a corrupt published body fails instead of resetting the history", () => {
  const setup = harness("{\"versions\": \"not-an-array\"}");
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /is not a versions index/);
  assert.doesNotMatch(setup.calls(), / upload /);
  assert.equal(setup.raw(), '{"versions": "not-an-array"}');
});

test("an asset that is listed but cannot be downloaded is its own failure", () => {
  const setup = harness(INDEX, { FAIL_DOWNLOAD: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /is listed on studio-update-catalog but could not be downloaded/);
  assert.doesNotMatch(setup.calls(), / upload /);
});

test("an unreadable channel release is never read as a first run", () => {
  const setup = harness(INDEX, { NO_CHANNEL: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /channel release studio-update-catalog is unreadable/);
  assert.doesNotMatch(setup.calls(), / upload /);
});

test("a refused upload is reported as a refusal", () => {
  const setup = harness(INDEX, { FAIL_UPLOAD: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /upload of studio-versions\.json to studio-update-catalog was refused/);
});

test("an empty published body is read as corruption, never as a first run", () => {
  const setup = harness("");
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /came back from studio-update-catalog empty/);
  assert.doesNotMatch(setup.calls(), / upload /);
});

test("an asset list that cannot be read stops before anything is written", () => {
  const setup = harness(INDEX, { FAIL_ASSETS: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /could not list the assets of studio-update-catalog/);
  assert.doesNotMatch(setup.calls(), / upload /);
});

test("an upload the channel cannot serve back fails the release", () => {
  const setup = harness(INDEX, { FAIL_READBACK: "1" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /was uploaded to studio-update-catalog but cannot be read back/);
});

test("a keep bound that would empty the index is refused", () => {
  const setup = harness(INDEX, { KEEP: "0" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /KEEP must be at least 1/);
  assert.equal(setup.calls(), "");
});

test("a release that never got published cannot enter the index", () => {
  const setup = harness(INDEX, { PUBLISHED_AT: "null" });
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /reports no publishedAt/);
  assert.doesNotMatch(setup.calls(), / upload /);
});

test("republishing a withdrawn version stops rather than serving a stale index", () => {
  const setup = harness();
  const run = setup.run(["merge", "v2.36.0", "studio-v2.36.0", "false"], "");
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /is not in the merged index/);
  assert.doesNotMatch(setup.calls(), / upload /);
});

test("a merged index that is not publishable never reaches the channel", () => {
  const broken = {
    schemaVersion: 1,
    updatedAt: "2026-12-01T00:00:00Z",
    versions: [{ ...row("2.37.0"), channel: "" }],
  };
  const setup = harness(broken);
  const run = merge(setup);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /not a publishable index/);
  assert.match(run.stderr, /versions\[1\]\.channel/);
  assert.doesNotMatch(setup.calls(), / upload /);
});

// The same catalog as a release line that never had to withdraw anything.
const PUBLISHED = { schemaVersion: 1, updatedAt: INDEX.updatedAt, versions: INDEX.versions };

test("withdrawing moves the row out and the channel reads back with its reason", () => {
  const setup = harness(PUBLISHED);
  const run = setup.run(["withdraw", "2.36.0", "installer will not launch"]);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.37.0"]);
  assert.equal(body.withdrawn[0].version, "v2.36.0");
  assert.equal(body.withdrawn[0].reason, "installer will not launch");
  assert.match(setup.calls(), new RegExp(`upload ${CHANNEL} \\S*${ASSET} --clobber`));
});

test("restoring puts the row back and drops the withdrawal", () => {
  const setup = harness(PUBLISHED);
  assert.equal(setup.run(["withdraw", "2.36.0", "installer will not launch"]).status, 0);
  const run = setup.run(["restore", "2.36.0"]);
  assert.equal(run.status, 0, run.stderr);
  const body = setup.body();
  assert.deepEqual(body.versions.map((entry) => entry.version), ["v2.37.0", "v2.36.0"]);
  assert.equal("withdrawn" in body, false);
});

test("withdrawing the last listed release is refused before anything is written", () => {
  const seed = { schemaVersion: 1, updatedAt: "2026-12-01T00:00:00Z", versions: [row("2.37.0")] };
  const setup = harness(seed);
  const run = setup.run(["withdraw", "2.37.0", "the only build"]);
  assert.notEqual(run.status, 0);
  assert.doesNotMatch(setup.calls(), / upload /);
});

test("an index with no rollback asset leaves nothing to withdraw", () => {
  const setup = harness(INDEX, { CATALOG_ASSETS: "latest.json" });
  const run = setup.run(["withdraw", "2.36.0", "nothing published"]);
  assert.notEqual(run.status, 0);
  assert.match(run.stderr, /carries no studio-versions\.json/);
});

test("the validator rejects an out-of-order or mis-tagged index", () => {
  const check = (index) =>
    spawnSync("node", [validator, writeFixture(index)], { encoding: "utf8", env: { ...process.env, GITHUB_REPOSITORY: REPO } });
  const good = { schemaVersion: 1, updatedAt: "2026-12-01T00:00:00Z", versions: [row("2.37.0"), row("2.36.0")] };
  assert.equal(check(good).status, 0);
  assert.match(check(good).stdout, /2 release\(s\)/);
  const swapped = { ...good, versions: [row("2.36.0"), row("2.37.0")] };
  const outOfOrder = check(swapped);
  assert.notEqual(outOfOrder.status, 0);
  assert.match(outOfOrder.stderr, /not newest-first/);
  const foreign = {
    ...good,
    versions: [{ ...row("2.37.0"), manifest: `https://example.com/studio-v2.37.0/latest.json` }],
  };
  assert.notEqual(check(foreign).status, 0);
  const envelope = { ...good };
  delete envelope.schemaVersion;
  assert.notEqual(check(envelope).status, 0);
  const both = { ...good, withdrawn: [{ ...row("2.37.0"), reason: "listed anyway" }] };
  assert.notEqual(check(both).status, 0);
});

function writeFixture(index) {
  const file = path.join(mkdtempSync(path.join(tmpdir(), "studio-valid-")), ASSET);
  writeFileSync(file, JSON.stringify(index));
  return file;
}

test("the validator names the release the pipeline has to have published", () => {
  const index = { schemaVersion: 1, updatedAt: "2026-12-01T00:00:00Z", versions: [row("2.37.0")] };
  const file = writeFixture(index);
  const node = (args) =>
    spawnSync("node", [validator, file, ...args], { encoding: "utf8", env: { ...process.env, GITHUB_REPOSITORY: REPO } });
  assert.equal(node(["2.37.0", "studio-v2.37.0"]).status, 0);
  assert.notEqual(node(["2.40.0"]).status, 0);
  assert.notEqual(node(["2.37.0", "studio-v2.40.0"]).status, 0);
});
