import { createHash } from "node:crypto";
import { open, readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import type { BlobPutParams, BlobRef } from "./protocol/index.js";

/** 单 blob 上限；initialize 的 limits 只能把预算调低，不能调高 */
const DEFAULT_MAX_BLOB_BYTES = 16 * 1024 * 1024;
/**
 * `data:` 与 `http:` 来源读出来的字节没有可回读的外部位置，只能常驻；
 * 这份预算管的就是它们的总量。`file:` 来源不占，上行附件按会话存活期保留，也不占。
 */
const DEFAULT_MAX_RESIDENT_BYTES = 64 * 1024 * 1024;
/** 未收齐的上传超过这个时间没有新块就丢弃 */
const UPLOAD_TTL_MS = 10 * 60 * 1000;
const IMAGE_MIME = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);

export function isImageMime(mime: string): boolean {
  return IMAGE_MIME.has(mime);
}

interface Upload {
  mime: string;
  size: number;
  sha256: string;
  name?: string;
  bytes: Buffer;
  touched: number;
}

export type PutResult = { next?: number } | { error: string };

interface Entry {
  ref: BlobRef;
  source: Source;
  /** 声明过这个 blob 的会话；同一内容被多个会话引用时只保留一份 */
  owners: Set<string>;
}

/**
 * `file` 按路径现读，字节零驻留；`bytes` 是下行读出来、吃常驻预算的字节；
 * `upload` 是上行附件，按协议要活满会话，单独记账、不参与下行预算。
 */
type Source = { kind: "bytes"; bytes: Buffer } | { kind: "file"; path: string } | { kind: "upload"; bytes: Buffer };

export interface BlobChunk {
  bytes: Buffer;
  next?: number;
}

interface Loaded {
  bytes: Buffer;
  mime: string;
  name?: string;
  /** `file:` 来源的本地路径；有它才能按块重读，字节不必常驻 */
  path?: string;
}

/**
 * 会话侧的 blob 目录：`declare` 一次，之后 `chunk` 始终可取。
 *
 * 不变量是「声明成功的 blob 一定能取回」——回放要把历史里的图片引用原样重建，
 * 而回放队列可以比任何字节预算都长，所以预算只作用于*能否声明*，
 * 不作用于*声明之后能否取*。超出预算时 `declare` 返回 `undefined`，
 * 调用方跳过该块。
 */
export class BlobStore {
  private readonly entries = new Map<string, Entry>();
  /** 会话 → 它声明过的 id；删除会话时按它回收，常驻预算才不会只增不减 */
  private readonly owned = new Map<string, Set<string>>();
  private readonly uploads = new Map<string, Upload>();
  private resident = 0;
  private maxBlobBytes = DEFAULT_MAX_BLOB_BYTES;
  private maxResidentBytes = DEFAULT_MAX_RESIDENT_BYTES;

  setMaxBlobBytes(bytes: number): void {
    this.maxBlobBytes = Math.max(0, bytes);
  }

  setMaxResidentBytes(bytes: number): void {
    this.maxResidentBytes = Math.max(0, bytes);
  }

  /**
   * 读一次来源拿 size 与 sha256，之后按块取。
   * 返回 `undefined` 表示来源不可读、超过单 blob 上限，或常驻预算已满。
   */
  async declare(session: string, uri: string, mime: string, name?: string): Promise<BlobRef | undefined> {
    const loaded = await loadUri(uri, mime);
    if (!loaded) return undefined;
    return this.admit(session, loaded.bytes, loaded.mime, name ?? loaded.name, loaded.path);
  }

  /** 声明一份已经在手的字节（历史消息里的附件载荷），口径与 `declare` 相同 */
  declareBytes(session: string, bytes: Buffer, mime: string, name?: string): BlobRef | undefined {
    return this.admit(session, bytes, mime, name, undefined);
  }

  private admit(
    session: string,
    bytes: Buffer,
    mime: string,
    name: string | undefined,
    path: string | undefined,
  ): BlobRef | undefined {
    const sha256 = createHash("sha256").update(bytes).digest("hex");
    const id = `blob-${sha256.slice(0, 24)}`;
    const known = this.entries.get(id);
    if (known) {
      known.owners.add(session);
      this.track(session, id);
      return known.ref;
    }
    if (bytes.length > this.maxBlobBytes) return undefined;

    const source: Source = path === undefined ? { kind: "bytes", bytes } : { kind: "file", path };
    if (source.kind === "bytes") {
      if (this.resident + bytes.length > this.maxResidentBytes) return undefined;
      this.resident += bytes.length;
    }

    const ref: BlobRef = {
      id,
      mime,
      size: bytes.length,
      sha256,
      ...(name === undefined ? {} : { name }),
    };
    this.entries.set(id, { ref, source, owners: new Set([session]) });
    this.track(session, id);
    return ref;
  }

  /** 会话删除时回收它的 blob；还有别的会话引用同一内容时保留 */
  drop(session: string): void {
    const ids = this.owned.get(session);
    if (ids === undefined) return;
    this.owned.delete(session);
    for (const id of ids) {
      const entry = this.entries.get(id);
      if (entry === undefined) continue;
      entry.owners.delete(session);
      if (entry.owners.size > 0) continue;
      this.entries.delete(id);
      if (entry.source.kind === "bytes") this.resident -= entry.source.bytes.length;
    }
  }

  /**
   * 收一块上行附件。id 由前端分配，同一份字节只在末块核对大小与 sha256。
   * 返回 `{next}` 表示还要下一块，`{}` 表示整份收齐。
   */
  putChunk(session: string, params: BlobPutParams): PutResult {
    const now = Date.now();
    for (const [id, upload] of this.uploads) {
      if (now - upload.touched > UPLOAD_TTL_MS) this.uploads.delete(id);
    }

    const mime = (params.mime.split(";")[0] ?? "").trim();
    if (!isImageMime(mime)) return { error: `unsupported attachment mime \`${params.mime}\`` };
    if (params.size > this.maxBlobBytes) {
      return { error: `blob \`${params.blob}\` exceeds the ${this.maxBlobBytes}-byte limit` };
    }
    const sha256 = params.sha256.toLowerCase();

    const complete = this.entries.get(params.blob);
    if (complete !== undefined) {
      const same =
        complete.ref.mime === mime &&
        complete.ref.size === params.size &&
        complete.ref.sha256 === sha256;
      return same
        ? {}
        : { error: `blob \`${params.blob}\` is already complete with different bytes` };
    }

    const chunk = Buffer.from(params.bytes_b64, "base64");
    let upload = this.uploads.get(params.blob);
    if (upload !== undefined) {
      if (upload.mime !== mime || upload.size !== params.size || upload.sha256 !== sha256) {
        this.uploads.delete(params.blob);
        return { error: `blob \`${params.blob}\` declarations changed mid-upload` };
      }
      // 失败重试会从首块重来：同一 id 的声明已经核对过，旧半截丢掉
      if (params.offset === 0) upload.bytes = Buffer.alloc(0);
      else if (params.offset !== upload.bytes.length) {
        return { error: `blob offset ${params.offset} does not follow ${upload.bytes.length}` };
      }
      upload.bytes = Buffer.concat([upload.bytes, chunk]);
      upload.touched = now;
    } else {
      if (params.offset !== 0) return { error: `blob offset ${params.offset} must start at 0` };
      upload = {
        mime,
        size: params.size,
        sha256,
        ...(params.name === undefined ? {} : { name: params.name }),
        bytes: chunk,
        touched: now,
      };
      this.uploads.set(params.blob, upload);
    }

    if (upload.bytes.length > upload.size) {
      this.uploads.delete(params.blob);
      return { error: `blob \`${params.blob}\` bytes exceed the declared size` };
    }
    if (upload.bytes.length < upload.size) return { next: upload.bytes.length };

    this.uploads.delete(params.blob);
    const actual = createHash("sha256").update(upload.bytes).digest("hex");
    if (actual !== upload.sha256) {
      return { error: `blob \`${params.blob}\` failed sha256 verification` };
    }
    const ref: BlobRef = {
      id: params.blob,
      mime,
      size: params.size,
      sha256: actual,
      ...(params.name === undefined ? {} : { name: params.name }),
    };
    this.entries.set(params.blob, { ref, source: { kind: "upload", bytes: upload.bytes }, owners: new Set([session]) });
    this.track(session, params.blob);
    return {};
  }

  /** 常驻字节（下行声明或上行收齐）的完整内容；`file:` 来源按块现读 */
  read(id: string): Buffer | undefined {
    const entry = this.entries.get(id);
    if (entry === undefined || entry.source.kind === "file") return undefined;
    return entry.source.bytes;
  }

  /** 按 offset 取一块；来源在声明之后失效时返回 `undefined` */
  async chunk(id: string, offset: number, maxBytes: number): Promise<BlobChunk | undefined> {
    const entry = this.entries.get(id);
    if (!entry) return undefined;
    const size = entry.ref.size;
    const start = Math.min(offset, size);
    const end = start + Math.min(maxBytes, size - start);
    const bytes = await read(entry.source, start, end - start);
    if (bytes === undefined) return undefined;
    return { bytes, ...(end < size ? { next: end } : {}) };
  }

  private track(session: string, id: string): void {
    let ids = this.owned.get(session);
    if (ids === undefined) {
      ids = new Set();
      this.owned.set(session, ids);
    }
    ids.add(id);
  }
}

async function read(source: Source, offset: number, length: number): Promise<Buffer | undefined> {
  if (length === 0) return Buffer.alloc(0);
  if (source.kind !== "file") return source.bytes.subarray(offset, offset + length);
  const handle = await open(source.path, "r").catch(() => undefined);
  if (!handle) return undefined;
  try {
    const buffer = Buffer.alloc(length);
    const { bytesRead } = await handle.read(buffer, 0, length, offset);
    return buffer.subarray(0, bytesRead);
  } catch {
    return undefined;
  } finally {
    await handle.close();
  }
}

async function loadUri(uri: string, fallbackMime: string): Promise<Loaded | undefined> {
  if (uri.startsWith("data:")) {
    const comma = uri.indexOf(",");
    if (comma < 0) return undefined;
    const meta = uri.slice(5, comma);
    const payload = uri.slice(comma + 1);
    const mime = meta.split(";")[0] || fallbackMime;
    if (!meta.includes(";base64")) {
      return { bytes: Buffer.from(decodeURIComponent(payload), "utf8"), mime };
    }
    return { bytes: Buffer.from(payload, "base64"), mime };
  }

  if (uri.startsWith("file:")) {
    try {
      const path = fileURLToPath(uri);
      return { bytes: await readFile(path), mime: fallbackMime, path };
    } catch {
      return undefined;
    }
  }

  if (uri.startsWith("http://") || uri.startsWith("https://")) {
    try {
      const response = await fetch(uri, { signal: AbortSignal.timeout(15_000) });
      if (!response.ok) return undefined;
      const buffer = Buffer.from(await response.arrayBuffer());
      const header = response.headers.get("content-type");
      return { bytes: buffer, mime: header?.split(";")[0] || fallbackMime };
    } catch {
      return undefined;
    }
  }

  return undefined;
}
