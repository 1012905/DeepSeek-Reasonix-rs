import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const script = path.join(here, "studio-update-manifest.mjs");
const REPO = "1012905/DeepSeek-Reasonix-rs";
const TAG = "studio-v1.0.0-alpha.7";
const NOTES = `https://github.com/${REPO}/releases/download/${TAG}/notes.md`;

// One leg ships several packages per platform, and only one of each is the
// artifact a client boots: the rest are the same build in formats a person
// installs by hand.
const PACKAGES = [
  "ReasonixStudio-windows-amd64-installer.exe",
  "ReasonixStudio-windows-amd64-bootstrap.exe",
  "ReasonixStudio-darwin-arm64.dmg",
  "ReasonixStudio-darwin-arm64.zip",
  "ReasonixStudio-linux-amd64.deb",
  "ReasonixStudio-linux-amd64.rpm",
  "ReasonixStudio-linux-amd64.AppImage",
];

// A dist directory exactly as the publish job hands it over: every package
// signed, plus the unsigned note the catalog points at.
function stage(t) {
  const dist = mkdtempSync(path.join(process.env.TMPDIR || process.env.TEMP || path.dirname(process.execPath), "studio-dist-"));
  for (const name of [...PACKAGES, "notes.md"]) {
    writeFileSync(path.join(dist, name), `${name} bytes`);
    if (name !== "notes.md") writeFileSync(`${path.join(dist, name)}.minisig`, `untrusted comment: sig for ${name}\n`);
  }
  t.after(() => rmSync(dist, { recursive: true, force: true }));
  return dist;
}

function run(dist, out) {
  const done = spawnSync(process.execPath, [script, dist, "1.0.0-alpha.7", TAG, NOTES, out], {
    encoding: "utf8",
    env: { ...process.env, GITHUB_REPOSITORY: REPO },
  });
  return {
    status: done.status,
    error: `${done.stderr}${done.stdout}`,
    manifest: existsSync(out) ? JSON.parse(readFileSync(out, "utf8")) : {},
  };
}

test("each platform key names the bootable package, not whichever the directory listed last", async (t) => {
  const dist = stage(t);
  const out = path.join(dist, "latest.json");
  const { status, error, manifest } = run(dist, out);
  assert.equal(status, 0, error);
  assert.deepEqual(Object.keys(manifest.platforms).sort(), ["darwin-arm64", "linux-x86_64", "windows-x86_64"]);
  const named = Object.fromEntries(
    Object.entries(manifest.platforms).map(([key, entry]) => [key, decodeURIComponent(entry.url.split("/").pop())]),
  );
  assert.deepEqual(named, {
    "windows-x86_64": "ReasonixStudio-windows-amd64-installer.exe",
    "darwin-arm64": "ReasonixStudio-darwin-arm64.zip",
    "linux-x86_64": "ReasonixStudio-linux-amd64.rpm",
  });
  // The bootstrap and the hand-install formats ride the same release but serve
  // nobody an update.
  const urls = Object.values(manifest.platforms).map((entry) => entry.url).join(" ");
  for (const other of ["bootstrap", ".dmg", ".deb", "AppImage"]) {
    assert.ok(!urls.includes(other), `${urls} must not name ${other}`);
  }
  for (const [key, entry] of Object.entries(manifest.platforms)) {
    assert.match(entry.sha256, /^[0-9a-f]{64}$/, key);
    assert.ok(entry.signature.endsWith(".minisig"), key);
    assert.ok(entry.size > 0, key);
  }
});

test("a platform whose package is missing fails the catalog instead of omitting it", async (t) => {
  const dist = stage(t);
  rmSync(path.join(dist, "ReasonixStudio-linux-amd64.rpm"));
  const { status, error } = run(dist, path.join(dist, "latest.json"));
  assert.equal(status, 1, "an absent platform entry is a client that can never update");
  assert.match(error, /linux-x86_64: no artifact ending -linux-amd64\.rpm/);
});

test("two packages answering one platform refuse the release rather than picking one", async (t) => {
  const dist = stage(t);
  writeFileSync(path.join(dist, "ReasonixStudio-legacy-linux-amd64.rpm"), "second rpm");
  writeFileSync(`${path.join(dist, "ReasonixStudio-legacy-linux-amd64.rpm")}.minisig`, "untrusted comment: sig\n");
  const { status, error } = run(dist, path.join(dist, "latest.json"));
  assert.equal(status, 1, "directory order must not decide what a platform boots");
  assert.match(error, /linux-x86_64 would be served by 2 artifacts/);
});

test("an unsigned package is reported as missing, not as a crashed stat", async (t) => {
  const dist = stage(t);
  rmSync(path.join(dist, "ReasonixStudio-darwin-arm64.zip.minisig"));
  const { status, error } = run(dist, path.join(dist, "latest.json"));
  assert.equal(status, 1);
  assert.match(error, /missing signature asset ReasonixStudio-darwin-arm64\.zip\.minisig/);
});
