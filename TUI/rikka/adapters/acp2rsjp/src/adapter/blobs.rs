//! 每会话的图片缓存：按内容哈希去重，按写入顺序淘汰；上行附件另存一份原始字节

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use agent_client_protocol_schema::v1::ImageContent;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;

use crate::bridge::image::{self, DecodeError};
use crate::protocol::{
    AdapterError, BlobGetParams, BlobGetResult, BlobPutParams, BlobPutResult, BlobRef, ErrorCode,
    SessionId, caps, method,
};

use super::{Dispatch, Error, Reply, Server, decode, to_value, unknown_session};

/// 与主仓库 `BLOB_CHUNK_BYTES` 一致；前端单次最多取这么多
pub(crate) const WIRE_CHUNK_BYTES: u32 = 256 * 1024;
/// 未收齐的上传超过这个时间没有新块就丢弃
const UPLOAD_TTL: Duration = Duration::from_secs(10 * 60);
/// 本轮只收图片：pdf / 音频将来再放宽
const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

pub(crate) struct BlobStore {
    entries: BTreeMap<String, Entry>,
    by_sha: BTreeMap<String, String>,
    order: VecDeque<String>,
    bytes: usize,
    max_bytes: usize,
    next: u64,
}

struct Entry {
    bytes: Arc<[u8]>,
    mime: String,
    sha256: String,
    name: Option<String>,
}

pub(crate) struct Chunk {
    pub bytes: Vec<u8>,
    pub next_offset: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InsertError {
    TooLarge(u64),
    Empty,
    Invalid,
}

/// 上行附件的收块与取回：id 由前端分配，收齐后按引用校验
#[derive(Default)]
pub(crate) struct UploadStore {
    uploads: BTreeMap<String, Upload>,
    entries: BTreeMap<String, UploadEntry>,
}

struct Upload {
    mime: String,
    size: u64,
    sha256: String,
    bytes: Vec<u8>,
    touched: Instant,
}

pub(crate) struct UploadEntry {
    pub(crate) bytes: Arc<[u8]>,
    pub(crate) mime: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PutError {
    /// 参数本身不成立，回 `-32602`
    Invalid(String),
    /// 整份拒收，回 `-32000`
    Rejected(String),
}

impl UploadStore {
    /// 收一块；`Ok(Some(next))` 还要下一块，`Ok(None)` 表示整份收齐
    pub(crate) fn put(
        &mut self,
        params: &BlobPutParams,
        max_blob: u64,
    ) -> Result<Option<u64>, PutError> {
        let now = Instant::now();
        self.uploads
            .retain(|_, upload| now.duration_since(upload.touched) <= UPLOAD_TTL);

        let mime = params
            .mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !IMAGE_MIMES.contains(&mime.as_str()) {
            return Err(PutError::Invalid(format!(
                "unsupported attachment mime `{}`",
                params.mime
            )));
        }
        if params.size > max_blob {
            return Err(PutError::Rejected(format!(
                "blob `{}` exceeds the {max_blob}-byte limit",
                params.blob
            )));
        }
        let sha256 = params.sha256.to_ascii_lowercase();

        if let Some(entry) = self.entries.get(&params.blob) {
            let same = entry.mime == mime && entry.size == params.size && entry.sha256 == sha256;
            return if same {
                Ok(None)
            } else {
                Err(PutError::Rejected(format!(
                    "blob `{}` is already complete with different bytes",
                    params.blob
                )))
            };
        }

        let chunk = STANDARD.decode(&params.bytes_b64).map_err(|error| {
            PutError::Invalid(format!(
                "blob `{}` is not valid base64: {error}",
                params.blob
            ))
        })?;

        match self.uploads.entry(params.blob.clone()) {
            std::collections::btree_map::Entry::Occupied(mut slot) => {
                let upload = slot.get_mut();
                if upload.mime != mime || upload.size != params.size || upload.sha256 != sha256 {
                    slot.remove();
                    return Err(PutError::Rejected(format!(
                        "blob `{}` declarations changed mid-upload",
                        params.blob
                    )));
                }
                // 失败重试会从首块重来：同一 id 的声明已经核对过，旧半截丢掉
                if params.offset == 0 {
                    upload.bytes.clear();
                } else if params.offset != upload.bytes.len() as u64 {
                    return Err(PutError::Invalid(format!(
                        "blob offset {} does not follow {}",
                        params.offset,
                        upload.bytes.len()
                    )));
                }
                upload.bytes.extend_from_slice(&chunk);
                upload.touched = now;
            }
            std::collections::btree_map::Entry::Vacant(slot) => {
                if params.offset != 0 {
                    return Err(PutError::Invalid(format!(
                        "blob offset {} must start at 0",
                        params.offset
                    )));
                }
                slot.insert(Upload {
                    mime,
                    size: params.size,
                    sha256,
                    bytes: chunk,
                    touched: now,
                });
            }
        }

        let upload = self
            .uploads
            .get(&params.blob)
            .expect("the upload exists after the chunk was appended");
        if upload.bytes.len() as u64 > upload.size {
            self.uploads.remove(&params.blob);
            return Err(PutError::Invalid(format!(
                "blob `{}` bytes exceed the declared size",
                params.blob
            )));
        }
        if (upload.bytes.len() as u64) < upload.size {
            return Ok(Some(upload.bytes.len() as u64));
        }

        let upload = self
            .uploads
            .remove(&params.blob)
            .expect("a complete upload was in flight");
        let actual = image::sha256_hex(&upload.bytes);
        if actual != upload.sha256 {
            return Err(PutError::Rejected(format!(
                "blob `{}` failed sha256 verification",
                params.blob
            )));
        }
        self.entries.insert(
            params.blob.clone(),
            UploadEntry {
                bytes: upload.bytes.into(),
                mime: upload.mime,
                size: upload.size,
                sha256: actual,
            },
        );
        Ok(None)
    }

    /// prompt 引用对应已收齐的字节；大小、sha 或 mime 不符都不算
    pub(crate) fn resolve(&self, reference: &BlobRef) -> Option<&UploadEntry> {
        let entry = self.entries.get(&reference.id)?;
        (entry.size == reference.size
            && entry.sha256 == reference.sha256.to_ascii_lowercase()
            && entry.mime == reference.mime)
            .then_some(entry)
    }

    /// 回放缩略图按块取上传的字节
    pub(crate) fn chunk(&self, id: &str, offset: u64, max_bytes: u32) -> Option<Chunk> {
        let entry = self.entries.get(id)?;
        let start = usize::try_from(offset)
            .ok()
            .filter(|start| *start <= entry.bytes.len())?;
        let limit = if max_bytes == 0 {
            WIRE_CHUNK_BYTES
        } else {
            max_bytes.min(WIRE_CHUNK_BYTES)
        } as usize;
        let end = start.saturating_add(limit).min(entry.bytes.len());
        Some(Chunk {
            bytes: entry.bytes[start..end].to_vec(),
            next_offset: (end < entry.bytes.len()).then_some(end as u64),
        })
    }
}

impl BlobStore {
    pub(crate) fn new(max_bytes: usize) -> Self {
        Self {
            entries: BTreeMap::new(),
            by_sha: BTreeMap::new(),
            order: VecDeque::new(),
            bytes: 0,
            max_bytes,
            next: 0,
        }
    }

    pub(crate) fn insert(
        &mut self,
        image: &ImageContent,
        max_blob: u64,
    ) -> Result<BlobRef, InsertError> {
        let decoded = image::decode(image, max_blob).map_err(|error| match error {
            DecodeError::TooLarge => InsertError::TooLarge(max_blob),
            DecodeError::Empty => InsertError::Empty,
            DecodeError::InvalidBase64 | DecodeError::MissingMime => InsertError::Invalid,
        })?;
        let size = decoded.bytes.len() as u64;
        let sha256 = image::sha256_hex(&decoded.bytes);
        if let Some(id) = self.by_sha.get(&sha256).cloned() {
            let entry = self.entries.get(&id).expect("sha index points at an entry");
            return Ok(BlobRef {
                id,
                mime: entry.mime.clone(),
                size,
                sha256: entry.sha256.clone(),
                name: entry.name.clone(),
            });
        }

        self.next += 1;
        let id = format!("blob-{}", self.next);
        let bytes: Arc<[u8]> = decoded.bytes.into();
        self.bytes += bytes.len();
        self.entries.insert(
            id.clone(),
            Entry {
                bytes: Arc::clone(&bytes),
                mime: decoded.mime,
                sha256: sha256.clone(),
                name: decoded.name,
            },
        );
        self.by_sha.insert(sha256.clone(), id.clone());
        self.order.push_back(id.clone());
        self.evict();
        let entry = self.entries.get(&id).expect("just inserted");
        Ok(BlobRef {
            id,
            mime: entry.mime.clone(),
            size,
            sha256,
            name: entry.name.clone(),
        })
    }

    pub(crate) fn chunk(&self, id: &str, offset: u64, max_bytes: u32) -> Option<Chunk> {
        let entry = self.entries.get(id)?;
        let start = usize::try_from(offset)
            .ok()
            .filter(|start| *start <= entry.bytes.len())?;
        let limit = if max_bytes == 0 {
            WIRE_CHUNK_BYTES
        } else {
            max_bytes.min(WIRE_CHUNK_BYTES)
        } as usize;
        let end = start.saturating_add(limit).min(entry.bytes.len());
        let bytes = entry.bytes[start..end].to_vec();
        let next_offset = (end < entry.bytes.len()).then_some(end as u64);
        Some(Chunk { bytes, next_offset })
    }

    fn evict(&mut self) {
        // 至少保留最新一张：单张合法图片即使大于缓存上限也要能取
        while self.bytes > self.max_bytes && self.order.len() > 1 {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            let Some(entry) = self.entries.remove(&oldest) else {
                continue;
            };
            self.bytes = self.bytes.saturating_sub(entry.bytes.len());
            self.by_sha.remove(&entry.sha256);
        }
    }
}

/// 把一张 ACP 图片写入会话缓存；超限或格式不对就放弃这张图
pub(crate) fn store(
    blobs: &mut BTreeMap<SessionId, BlobStore>,
    cache_bytes: usize,
    session: &SessionId,
    image: &ImageContent,
    max_blob: u64,
) -> Option<BlobRef> {
    let store = blobs
        .entry(session.clone())
        .or_insert_with(|| BlobStore::new(cache_bytes));
    match store.insert(image, max_blob) {
        Ok(blob) => Some(blob),
        Err(InsertError::TooLarge(limit)) => {
            eprintln!("[acp] dropping an image larger than {limit} bytes");
            None
        }
        Err(_) => {
            eprintln!("[acp] dropping an invalid image payload");
            None
        }
    }
}

impl Server {
    /// 收一块上行附件；`session` 必须是已登记的会话
    pub(super) fn blob_put(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: BlobPutParams = decode(params)?;
        self.require_cap(&[caps::PROMPT_ATTACHMENTS], method::BLOB_PUT)?;
        if !self.state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        let max_blob = self.blob_max_bytes;
        let store = self
            .state
            .uploads
            .entry(params.session.clone())
            .or_default();
        match store.put(&params, max_blob) {
            Ok(next) => Ok(Dispatch::Reply(Reply::ok(to_value(&BlobPutResult {
                next_offset: next,
            })))),
            Err(PutError::Invalid(message)) => Err(Error::invalid_params(message)),
            Err(PutError::Rejected(message)) => Err(Error::business(AdapterError {
                code: ErrorCode::Protocol,
                message,
                retryable: false,
                session: Some(params.session.clone()),
                turn: None,
            })),
        }
    }

    /// 把 prompt 的附件引用换成 ACP 图片块；引用缺失或未收齐就拒绝整条提示
    pub(super) fn attachment_images(
        &self,
        session: &SessionId,
        attachments: &[BlobRef],
    ) -> Result<Vec<ImageContent>, Error> {
        let mut images = Vec::with_capacity(attachments.len());
        for reference in attachments {
            let entry = self
                .state
                .uploads
                .get(session)
                .and_then(|store| store.resolve(reference));
            let Some(entry) = entry else {
                return Err(Error::business(AdapterError {
                    code: ErrorCode::Protocol,
                    message: format!("attachment `{}` was not uploaded", reference.id),
                    retryable: false,
                    session: Some(session.clone()),
                    turn: None,
                }));
            };
            images.push(ImageContent::new(
                STANDARD.encode(&entry.bytes),
                entry.mime.clone(),
            ));
        }
        Ok(images)
    }

    /// 前端按 256 KiB 分片拉取图片；offset 必须落在已存字节内
    pub(super) fn blob_get(&mut self, params: Value) -> Result<Dispatch, Error> {
        let params: BlobGetParams = decode(params)?;
        let allowed = [caps::CHAT_IMAGES, caps::PROMPT_ATTACHMENTS]
            .iter()
            .any(|capability| self.state.capabilities.contains(capability));
        if !allowed {
            return Err(Error::capability(caps::CHAT_IMAGES, method::BLOB_GET, None));
        }
        if !self.state.sessions.contains_key(&params.session) {
            return Err(unknown_session(&params.session));
        }
        let chunk =
            self.state
                .blobs
                .get(&params.session)
                .and_then(|store| store.chunk(&params.blob, params.offset, params.max_bytes))
                .or_else(|| {
                    self.state.uploads.get(&params.session).and_then(|store| {
                        store.chunk(&params.blob, params.offset, params.max_bytes)
                    })
                });
        let Some(chunk) = chunk else {
            return Err(unknown_blob(&params));
        };
        Ok(Dispatch::Reply(Reply::ok(to_value(&BlobGetResult {
            bytes_b64: STANDARD.encode(chunk.bytes),
            next_offset: chunk.next_offset,
        }))))
    }
}

fn unknown_blob(params: &BlobGetParams) -> Error {
    Error::business(AdapterError {
        code: ErrorCode::Protocol,
        message: format!("unknown blob `{}` at offset {}", params.blob, params.offset),
        retryable: false,
        session: Some(params.session.clone()),
        turn: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    fn image(data: &str) -> ImageContent {
        ImageContent::new(data, "image/png")
    }

    #[test]
    fn inserts_dedupes_and_chunks() {
        let mut store = BlobStore::new(4096);
        let first = store.insert(&image(PIXEL), 1024).expect("insert");
        let again = store.insert(&image(PIXEL), 1024).expect("dedupe");
        assert_eq!(first.id, again.id);
        assert_eq!(first.size, 70);

        let head = store.chunk(&first.id, 0, 16).expect("head");
        assert_eq!(head.bytes.len(), 16);
        assert_eq!(head.next_offset, Some(16));
        let full = store.chunk(&first.id, 0, 0).expect("default chunk");
        assert_eq!(full.bytes.len(), 70);
        assert_eq!(full.next_offset, None);
        let tail = store.chunk(&first.id, 64, 16).expect("tail");
        assert_eq!(tail.bytes.len(), 6);
        assert_eq!(tail.next_offset, None);
        assert!(store.chunk(&first.id, 71, 16).is_none());
        assert!(store.chunk("missing", 0, 16).is_none());
    }

    #[test]
    fn evicts_oldest_when_cache_is_full() {
        let mut store = BlobStore::new(40);
        let first = store.insert(&image(PIXEL), 1024).expect("first");
        let second = store.insert(&image(PIXEL), 1024).expect("same content");
        assert_eq!(first.id, second.id, "same content is one entry");

        // 换一份不同内容（末尾补一个字节的 base64 仍不是合法 PNG，但解码不校验格式）
        let other = "aGVsbG8=";
        let third = store.insert(&image(other), 1024).expect("second content");
        assert_ne!(first.id, third.id);
        assert!(store.chunk(&first.id, 0, 16).is_none(), "oldest evicted");
        assert!(store.chunk(&third.id, 0, 16).is_some());
    }

    #[test]
    fn oversized_image_is_rejected() {
        let mut store = BlobStore::new(4096);
        assert_eq!(
            store.insert(&image(PIXEL), 10),
            Err(InsertError::TooLarge(10))
        );
    }
}
