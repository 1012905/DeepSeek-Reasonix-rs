import type { BlobRef } from "../protocol/index.js";
import { isImageMime, type BlobStore } from "../blobs.js";

interface StoredFile {
  data?: unknown;
  mime?: unknown;
  name?: unknown;
}

/**
 * 历史消息里的附件是存储形态 `{data: base64, mime, name?}`，里面没有前端当初的
 * `BlobRef`；按内容重新声明成 blob，重放才有引用可取图。非图片与坏数据跳过。
 */
export function attachmentsFromFiles(
  session: string,
  files: unknown,
  blobs: BlobStore,
): BlobRef[] | undefined {
  if (!Array.isArray(files)) return undefined;
  const refs: BlobRef[] = [];
  for (const value of files) {
    const file = value as StoredFile | null;
    if (typeof file?.data !== "string" || file.data.length === 0) continue;
    const mime = typeof file.mime === "string" ? (file.mime.split(";")[0] ?? "").trim() : "";
    if (!isImageMime(mime)) continue;
    const name = typeof file.name === "string" && file.name.length > 0 ? file.name : undefined;
    const ref = blobs.declareBytes(session, Buffer.from(file.data, "base64"), mime, name);
    if (ref !== undefined) refs.push(ref);
  }
  return refs.length === 0 ? undefined : refs;
}
