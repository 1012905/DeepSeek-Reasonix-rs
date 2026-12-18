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
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("..", import.meta.url));
const read = (...parts) => readFileSync(path.join(root, ...parts), "utf8");

const UPDATER_VERIFY = path.join("Core", "crates", "serve", "src", "updater", "verify.rs");
const REGISTRY_VERIFY = path.join("Core", "crates", "ext", "src", "registry", "verify.rs");
const RELEASE_WORKFLOW = path.join(".github", "workflows", "release-studio-tauri.yml");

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
