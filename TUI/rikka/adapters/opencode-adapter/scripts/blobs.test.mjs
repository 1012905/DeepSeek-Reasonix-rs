import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { mkdtemp, rm, unlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { BlobStore } from "../dist/blobs.js";

const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const dataUri = (bytes, mime = "application/octet-stream") =>
  `data:${mime};base64,${Buffer.from(bytes).toString("base64")}`;

test("declares a data URI and serves contiguous chunks", async () => {
  const store = new BlobStore();
  const bytes = Buffer.from("hello blob");
  const ref = await store.declare("s-1", dataUri(bytes, "text/plain"), "text/plain", "hello.txt");
  assert.ok(ref);
  assert.equal(ref.size, bytes.length);
  assert.equal(ref.sha256, sha256(bytes));
  assert.equal(ref.name, "hello.txt");

  const first = await store.chunk(ref.id, 0, 4);
  assert.deepEqual([...first.bytes], [...bytes.subarray(0, 4)]);
  assert.equal(first.next, 4);

  const second = await store.chunk(ref.id, 4, 100);
  assert.deepEqual([...second.bytes], [...bytes.subarray(4)]);
  assert.equal(second.next, undefined);
});

test("slices base64 data at arbitrary offsets", async () => {
  const store = new BlobStore();
  const bytes = Buffer.from(Array.from({ length: 1000 }, (_, index) => index % 251));
  const ref = await store.declare("s-1", dataUri(bytes), "application/octet-stream");
  assert.ok(ref);

  const collected = [];
  let offset = 0;
  for (;;) {
    const chunk = await store.chunk(ref.id, offset, 7);
    assert.ok(chunk, "declared blobs stay readable");
    collected.push(...chunk.bytes);
    if (chunk.next === undefined) break;
    offset = chunk.next;
  }
  assert.deepEqual(collected, [...bytes]);
});

test("keeps file sources on disk instead of resident bytes", async () => {
  const dir = await mkdtemp(join(tmpdir(), "agent-tui-blob-"));
  const path = join(dir, "sample.bin");
  try {
    await writeFile(path, Buffer.from([1, 2, 3, 4]));
    const store = new BlobStore();
    const ref = await store.declare("s-1", pathToFileURL(path).href, "application/octet-stream");
    assert.ok(ref);
    assert.equal(ref.size, 4);

    const chunk = await store.chunk(ref.id, 1, 2);
    assert.deepEqual([...chunk.bytes], [2, 3]);

    // 文件源不在内存里留副本：改写磁盘后取到的就是新内容
    await writeFile(path, Buffer.from([9, 9, 9, 9]));
    const again = await store.chunk(ref.id, 1, 2);
    assert.deepEqual([...again.bytes], [9, 9]);

    // 来源失效后如实返回 undefined，而不是给出陈旧字节
    await unlink(path);
    assert.equal(await store.chunk(ref.id, 1, 2), undefined);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("deduplicates by content hash", async () => {
  const store = new BlobStore();
  const bytes = Buffer.from("same bytes");
  const first = await store.declare("s-1", dataUri(bytes), "text/plain", "a.txt");
  const second = await store.declare("s-1", dataUri(bytes), "text/plain", "b.txt");
  assert.ok(first);
  assert.ok(second);
  assert.equal(first.id, second.id);
  assert.equal(second.name, "a.txt", "first declaration wins");
});

test("keeps a shared blob until its last owner goes away", async () => {
  const store = new BlobStore();
  const bytes = Buffer.from("shared bytes");
  const first = await store.declare("s-1", dataUri(bytes), "text/plain");
  const second = await store.declare("s-2", dataUri(bytes), "text/plain");
  assert.ok(first);
  assert.ok(second);
  assert.equal(first.id, second.id);

  store.drop("s-1");
  assert.ok(await store.chunk(first.id, 0, 64), "the other session still owns it");
  store.drop("s-2");
  assert.equal(await store.chunk(first.id, 0, 64), undefined);
});

test("recycles the resident budget when a session is dropped", async () => {
  const store = new BlobStore();
  store.setMaxResidentBytes(8);
  assert.ok(await store.declare("s-1", dataUri(Buffer.from("12345678")), "text/plain"));
  // 预算已被 s-1 占满，换一份内容就声明不了
  assert.equal(
    await store.declare("s-2", dataUri(Buffer.from("abcdefgh")), "text/plain"),
    undefined,
  );
  store.drop("s-1");
  assert.ok(
    await store.declare("s-2", dataUri(Buffer.from("abcdefgh")), "text/plain"),
    "dropping a session frees its resident bytes",
  );
});

test("refuses to declare past the blob limit", async () => {
  const store = new BlobStore();
  store.setMaxBlobBytes(3);
  assert.equal(await store.declare("s-1", dataUri(Buffer.from("hello")), "text/plain"), undefined);
  assert.ok(await store.declare("s-1", dataUri(Buffer.from("hey")), "text/plain"));
});

test("reports unknown blobs and unreadable sources", async () => {
  const store = new BlobStore();
  assert.equal(await store.chunk("blob-missing", 0, 16), undefined);
  assert.equal(await store.declare("s-1", "file:///definitely/missing.png", "image/png"), undefined);
  assert.equal(await store.declare("s-1", "https://example.invalid/x.png", "image/png"), undefined);
});

test("declares non-base64 data URIs as text", async () => {
  const store = new BlobStore();
  const ref = await store.declare("s-1", "data:text/plain,hello%20world", "text/plain");
  assert.ok(ref);
  assert.equal(ref.size, "hello world".length);
  const chunk = await store.chunk(ref.id, 0, 64);
  assert.equal(chunk.bytes.toString(), "hello world");
});

const png = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3]);

function put(store, params) {
  return store.putChunk("s-1", { session: "s-1", mime: "image/png", size: png.length, sha256: sha256(png), ...params });
}

test("assembles an uploaded blob from ordered chunks", async () => {
  const store = new BlobStore();
  assert.deepEqual(put(store, { blob: "up-1", offset: 0, bytes_b64: png.subarray(0, 4).toString("base64") }), {
    next: 4,
  });
  assert.deepEqual(
    put(store, { blob: "up-1", offset: 4, bytes_b64: png.subarray(4).toString("base64"), name: "shot.png" }),
    {},
  );
  assert.deepEqual([...store.read("up-1")], [...png]);

  // 收齐的字节与 declare 的来源同一条取块路径，下行才能原样读回
  const chunk = await store.chunk("up-1", 2, 3);
  assert.deepEqual([...chunk.bytes], [...png.subarray(2, 5)]);
});

test("restarts an upload when the first chunk repeats", () => {
  const store = new BlobStore();
  put(store, { blob: "up-2", offset: 0, bytes_b64: png.subarray(0, 4).toString("base64") });
  assert.deepEqual(put(store, { blob: "up-2", offset: 0, bytes_b64: png.subarray(0, 2).toString("base64") }), {
    next: 2,
  });
  assert.deepEqual(put(store, { blob: "up-2", offset: 2, bytes_b64: png.subarray(2).toString("base64") }), {});
  assert.deepEqual([...store.read("up-2")], [...png]);
});

test("rejects a chunk that skips ahead", () => {
  const store = new BlobStore();
  put(store, { blob: "up-3", offset: 0, bytes_b64: png.subarray(0, 4).toString("base64") });
  const result = put(store, { blob: "up-3", offset: 6, bytes_b64: png.subarray(6).toString("base64") });
  assert.match(result.error, /does not follow 4/);
  assert.equal(store.read("up-3"), undefined);
});

test("rejects an upload whose bytes do not match the declared hash", () => {
  const store = new BlobStore();
  const result = put(store, { blob: "up-4", offset: 0, bytes_b64: png.toString("base64"), sha256: sha256("other") });
  assert.match(result.error, /sha256/);
  assert.equal(store.read("up-4"), undefined);
});

test("answers a repeated declaration of a completed upload idempotently", () => {
  const store = new BlobStore();
  put(store, { blob: "up-5", offset: 0, bytes_b64: png.toString("base64") });
  assert.deepEqual(put(store, { blob: "up-5", offset: 0, bytes_b64: png.toString("base64") }), {});
  assert.match(
    put(store, { blob: "up-5", offset: 0, bytes_b64: png.toString("base64"), size: png.length + 1 }).error,
    /already complete/,
  );
});

test("rejects non-image uploads and oversized blobs", () => {
  const store = new BlobStore();
  const text = put(store, { blob: "up-6", offset: 0, bytes_b64: "aGk=", mime: "text/plain", size: 2 });
  assert.match(text.error, /unsupported attachment mime/);
  store.setMaxBlobBytes(4);
  const big = put(store, { blob: "up-7", offset: 0, bytes_b64: png.toString("base64") });
  assert.match(big.error, /exceeds the 4-byte limit/);
});
