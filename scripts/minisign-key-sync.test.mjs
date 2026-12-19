// The Studio signing key is written down three times: the constant the update
// client verifies with, the constant the extension registry verifies with, and a
// literal the release workflow hand-copies for `minisign -V`. Nothing at compile
// time or release time relates them, so a rotation that reaches the client and
// not the workflow publishes a release whose own CI check passes while every
// installed client refuses it — and the other way round ships an artifact no
// `minisign -V` will confirm. This test reads all three files and refuses drift.
//
// It also decodes the key id from the base64 body and compares it to the hex id
// the two Rust literals claim in their untrusted comment, because that comment is
// what a human rotating the key reads and trusts.
//
// And it holds the BLAKE2b prehash to one definition. That hash decides whether an
// update is authentic, so a second copy is a second answer to that question: issue
// #483 recorded the two verifiers carrying it verbatim, with nothing watching. The
// tests below name the file that owns it and fail if any other file defines it, or
// if either verifier stops reaching through the shared module.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const read = (...parts) => readFileSync(path.join(root, ...parts), "utf8");

const UPDATER_VERIFY = path.join("Core", "crates", "serve", "src", "updater", "verify.rs");
const REGISTRY_VERIFY = path.join("Core", "crates", "ext", "src", "registry", "verify.rs");
const RELEASE_WORKFLOW = path.join(".github", "workflows", "release-studio-tauri.yml");
const HASH_HOME = path.join("Core", "crates", "core", "src", "blake2b.rs");
const UPDATER_MANIFEST = path.join("Core", "crates", "serve", "Cargo.toml");
const REGISTRY_MANIFEST = path.join("Core", "crates", "ext", "Cargo.toml");

// Every declaration that makes up the unkeyed BLAKE2b-512 implementation. A copy
// of any subset is enough to compute a digest, so each one is counted on its own:
// the function names are matched with their parameter list, so a call site or the
// specification test's own name cannot register as a definition.
const HASH_DECLARATIONS = [
  /(^|\s)fn blake2b_512\(/,
  /(^|\s)fn blake2b_compress\(/,
  /(^|\s)fn blake2b_g\(/,
  /(^|\s)const BLAKE2B_IV\b/,
  /(^|\s)const BLAKE2B_SIGMA\b/,
];

/** The base64 body of the minisign public key inside a Rust `EMBEDDED_PUBLIC_KEY`
 *  literal, plus the key id its untrusted comment claims. */
function embeddedKey(source, file) {
  const literal = source.match(/EMBEDDED_PUBLIC_KEY: &str = "([^"]*)"/);
  assert.ok(literal, `${file}: no EMBEDDED_PUBLIC_KEY literal found`);
  const [comment, body, ...rest] = literal[1].split("\\n").filter(Boolean);
  assert.equal(rest.length, 0, `${file}: EMBEDDED_PUBLIC_KEY carries more than two lines`);
  const claimed = comment.match(/minisign public key:\s*([0-9A-F]{16})/);
  assert.ok(claimed, `${file}: the untrusted comment names no hex key id`);
  return { body, claimedId: claimed[1] };
}

/** The key id minisign stores: bytes 2..10 of the decoded body, little-endian,
 *  printed as uppercase hex. This is the id `minisign -V` matches on. */
function decodedKeyId(body) {
  const raw = Buffer.from(body, "base64");
  assert.equal(raw.length, 2 + 8 + 32, "a minisign public key body is 42 bytes");
  assert.equal(raw.readUInt16LE(0), 0x6445, "the key algorithm must be Ed25519 (\"Ed\")");
  return raw.readBigUInt64LE(2).toString(16).toUpperCase().padStart(16, "0");
}

test("the release workflow verifies with the key the clients embed", () => {
  const updater = embeddedKey(read(UPDATER_VERIFY), UPDATER_VERIFY);
  const registry = embeddedKey(read(REGISTRY_VERIFY), REGISTRY_VERIFY);
  const workflow = read(RELEASE_WORKFLOW).match(/pubkey='([^']+)'/);
  assert.ok(
    workflow,
    `${RELEASE_WORKFLOW}: no pubkey='...' literal for the signing step to verify with`,
  );

  assert.equal(
    workflow[1],
    updater.body,
    "the release workflow checks artifacts with a different key than the update client embeds",
  );
  assert.equal(
    registry.body,
    updater.body,
    "the extension registry verifies against a different key than the updater does",
  );
});

test("the key id each literal claims is the one its bytes carry", () => {
  for (const file of [UPDATER_VERIFY, REGISTRY_VERIFY]) {
    const { body, claimedId } = embeddedKey(read(file), file);
    assert.equal(
      claimedId,
      decodedKeyId(body),
      `${file}: the comment claims ${claimedId} but the key bytes carry ${decodedKeyId(body)}`,
    );
  }
});

/** The tracked Rust sources the prehash could be defined in: the kernel crates, the
 *  mirrored TUI, the desktop shell's build-time Rust, and xtask. Files the index names
 *  but the worktree lacks are skipped, because an absent file defines nothing. */
function rustSources() {
  const listed = execFileSync("git", ["ls-files", "-z", "--", "Core", "GUI", "TUI", "xtask"], {
    cwd: root,
    encoding: "utf8",
    maxBuffer: 64e6,
  })
    .split("\0")
    .filter((rel) => rel.endsWith(".rs"))
    .map((rel) => rel.split("/").join(path.sep))
    .filter((rel) => existsSync(path.join(root, rel)));
  assert.ok(
    listed.length > 1000,
    `only ${listed.length} Rust sources were found; the scanned universe is too narrow`,
  );
  return listed;
}

/** Which of the five BLAKE2b declarations each file holds. */
function hashDeclarations(files) {
  const found = [];
  for (const rel of files) {
    const text = readFileSync(path.join(root, rel), "utf8");
    for (const re of HASH_DECLARATIONS) {
      if (re.test(text)) found.push({ rel, re });
    }
  }
  return found;
}

test("the BLAKE2b prehash is implemented in exactly one file", () => {
  const found = hashDeclarations(rustSources());
  const files = [...new Set(found.map((hit) => hit.rel))];
  assert.deepEqual(
    files,
    [HASH_HOME],
    `the unkeyed BLAKE2b-512 body is declared in ${files.length} file(s), not one: ` +
      `${files.join(", ") || "none"} — a second copy is a second answer to whether an ` +
      `update is authentic (issue #483). Both verifiers must call ${HASH_HOME} instead.`,
  );
  // Each declaration counted once: a file holding the whole implementation is the
  // only shape allowed, so a partial copy that redefines one constant still fails.
  for (const re of HASH_DECLARATIONS) {
    const hits = found.filter((hit) => hit.re === re);
    const where = hits.map((hit) => hit.rel).join(", ") || "nowhere";
    assert.equal(
      hits.length,
      1,
      `${re.source}: expected once in ${HASH_HOME}, found ${where}`,
    );
  }
});

test("both minisign verifiers reach the shared prehash", () => {
  for (const [manifest, verifier] of [
    [UPDATER_MANIFEST, UPDATER_VERIFY],
    [REGISTRY_MANIFEST, REGISTRY_VERIFY],
  ]) {
    const source = read(verifier);
    assert.match(
      source,
      /^use reasonix_core::blake2b::blake2b_512;$/m,
      `${verifier}: no longer imports the shared BLAKE2b-512`,
    );
    assert.ok(
      source.includes("blake2b_512(data)"),
      `${verifier}: the HashEdDSA artifact leg no longer prehashes the bytes it is handed`,
    );
    assert.ok(
      HASH_DECLARATIONS.every((re) => !re.test(source)),
      `${verifier}: declares part of the BLAKE2b body instead of calling ${HASH_HOME}`,
    );
    assert.match(
      read(manifest),
      /^reasonix-core = \{ workspace = true \}$/m,
      `${manifest}: dropped the reasonix-core dependency the prehash comes through`,
    );
  }
});
