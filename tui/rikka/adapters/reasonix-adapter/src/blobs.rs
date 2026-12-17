use std::collections::HashMap;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest, Sha256};

use crate::protocol::{BlobPutParams, BlobRef};

/// 未收齐的上传超过这个时间没有新块就丢弃
const UPLOAD_TTL: Duration = Duration::from_secs(10 * 60);
/// 本轮只收图片：pdf / 音频将来再放宽
const IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];

/// 拒收原因分两类：参数本身不成立回 `-32602`，整份拒收回 `-32000`
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PutError {
    Invalid(String),
    Rejected(String),
}

struct Upload {
    mime: String,
    size: u64,
    sha256: String,
    bytes: Vec<u8>,
    touched: Instant,
}

struct Entry {
    mime: String,
    size: u64,
    sha256: String,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub struct BlobStore {
    uploads: HashMap<String, Upload>,
    entries: HashMap<String, Entry>,
    max_blob_bytes: u64,
}

impl BlobStore {
    pub fn new(max_blob_bytes: u64) -> Self {
        Self {
            max_blob_bytes,
            ..Self::default()
        }
    }

    pub fn set_max_blob_bytes(&mut self, max_blob_bytes: u64) {
        self.max_blob_bytes = max_blob_bytes;
    }

    /// 收一块上行附件。`Ok(Some(next))` 还要下一块，`Ok(None)` 表示整份收齐
    pub fn put(&mut self, params: &BlobPutParams) -> Result<Option<u64>, PutError> {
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
        if params.size > self.max_blob_bytes {
            return Err(PutError::Rejected(format!(
                "blob `{}` exceeds the {}-byte limit",
                params.blob, self.max_blob_bytes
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
            std::collections::hash_map::Entry::Occupied(mut slot) => {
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
            std::collections::hash_map::Entry::Vacant(slot) => {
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
        let actual = hex_digest(&upload.bytes);
        if actual != upload.sha256 {
            return Err(PutError::Rejected(format!(
                "blob `{}` failed sha256 verification",
                params.blob
            )));
        }
        let entry = Entry {
            mime: upload.mime,
            size: upload.size,
            sha256: actual,
            bytes: upload.bytes,
        };
        self.entries.insert(params.blob.clone(), entry);
        Ok(None)
    }

    /// prompt 引用对应已收齐的字节；引用与已收内容不符按业务错误拒绝
    pub fn resolve(&self, reference: &BlobRef) -> Result<&[u8], String> {
        let entry = self
            .entries
            .get(&reference.id)
            .ok_or_else(|| format!("attachment `{}` was not uploaded", reference.id))?;
        if entry.size != reference.size
            || entry.sha256 != reference.sha256.to_ascii_lowercase()
            || entry.mime != reference.mime
        {
            return Err(format!(
                "attachment `{}` does not match its upload",
                reference.id
            ));
        }
        Ok(&entry.bytes)
    }

    /// 按 offset 取一块；`next` 是下一块的起点，末块为 `None`
    pub fn chunk(&self, id: &str, offset: u64, max_bytes: usize) -> Option<(Vec<u8>, Option<u64>)> {
        let entry = self.entries.get(id)?;
        let size = entry.bytes.len() as u64;
        let start = offset.min(size);
        let end = start.saturating_add((max_bytes as u64).min(size - start));
        let bytes = entry.bytes[start as usize..end as usize].to_vec();
        Some((bytes, (end < size).then_some(end)))
    }

    #[cfg(test)]
    fn bytes(&self, id: &str) -> Option<&[u8]> {
        self.entries.get(id).map(|entry| entry.bytes.as_slice())
    }
}

fn hex_digest(bytes: &[u8]) -> String {
    use std::fmt::Write as _;

    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        let _ = write!(text, "{byte:02x}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::SessionId;

    const PNG: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];

    fn params(blob: &str, offset: u64, bytes: &[u8]) -> BlobPutParams {
        BlobPutParams {
            session: SessionId::new("r1"),
            blob: blob.into(),
            mime: "image/png".into(),
            size: PNG.len() as u64,
            sha256: hex_digest(PNG),
            name: None,
            offset,
            bytes_b64: STANDARD.encode(bytes),
        }
    }

    #[test]
    fn assembles_an_upload_from_ordered_chunks() {
        let mut store = BlobStore::new(1024);
        assert_eq!(store.put(&params("up-1", 0, &PNG[..4])).unwrap(), Some(4));
        assert_eq!(store.put(&params("up-1", 4, &PNG[4..])).unwrap(), None);
        assert_eq!(store.bytes("up-1"), Some(PNG));

        let reference = BlobRef {
            id: "up-1".into(),
            mime: "image/png".into(),
            size: PNG.len() as u64,
            sha256: hex_digest(PNG),
            name: None,
        };
        assert_eq!(store.resolve(&reference).unwrap(), PNG);
    }

    #[test]
    fn restarts_an_upload_when_the_first_chunk_repeats() {
        let mut store = BlobStore::new(1024);
        store.put(&params("up-2", 0, &PNG[..4])).unwrap();
        assert_eq!(store.put(&params("up-2", 0, &PNG[..2])).unwrap(), Some(2));
        assert_eq!(store.put(&params("up-2", 2, &PNG[2..])).unwrap(), None);
        assert_eq!(store.bytes("up-2"), Some(PNG));
    }

    #[test]
    fn rejects_chunks_that_do_not_line_up() {
        let mut store = BlobStore::new(1024);
        store.put(&params("up-3", 0, &PNG[..4])).unwrap();
        assert!(matches!(
            store.put(&params("up-3", 6, &PNG[6..])),
            Err(PutError::Invalid(message)) if message.contains("does not follow 4")
        ));
        assert_eq!(store.bytes("up-3"), None);
    }

    #[test]
    fn rejects_an_upload_that_fails_its_hash() {
        let mut store = BlobStore::new(1024);
        let mut wrong = params("up-4", 0, PNG);
        wrong.sha256 = hex_digest(b"other");
        assert!(matches!(
            store.put(&wrong),
            Err(PutError::Rejected(message)) if message.contains("sha256")
        ));
        assert_eq!(store.bytes("up-4"), None);
    }

    #[test]
    fn a_completed_upload_is_idempotent_but_not_rewritable() {
        let mut store = BlobStore::new(1024);
        store.put(&params("up-5", 0, PNG)).unwrap();
        assert_eq!(store.put(&params("up-5", 0, PNG)).unwrap(), None);
        let mut changed = params("up-5", 0, PNG);
        changed.size += 1;
        assert!(matches!(
            store.put(&changed),
            Err(PutError::Rejected(message)) if message.contains("already complete")
        ));
    }

    #[test]
    fn rejects_non_images_and_oversized_blobs() {
        let mut store = BlobStore::new(1024);
        let mut text = params("up-6", 0, b"hi");
        text.mime = "text/plain".into();
        text.size = 2;
        text.sha256 = hex_digest(b"hi");
        assert!(matches!(
            store.put(&text),
            Err(PutError::Invalid(message)) if message.contains("unsupported attachment mime")
        ));

        store.set_max_blob_bytes(4);
        assert!(matches!(
            store.put(&params("up-7", 0, PNG)),
            Err(PutError::Rejected(message)) if message.contains("exceeds the 4-byte limit")
        ));
    }

    #[test]
    fn resolves_only_matching_references() {
        let mut store = BlobStore::new(1024);
        store.put(&params("up-8", 0, PNG)).unwrap();
        let missing = BlobRef {
            id: "up-x".into(),
            mime: "image/png".into(),
            size: PNG.len() as u64,
            sha256: hex_digest(PNG),
            name: None,
        };
        assert!(store.resolve(&missing).is_err());
        let wrong_size = BlobRef {
            size: PNG.len() as u64 + 1,
            ..missing
        };
        assert!(store.resolve(&wrong_size).is_err());
    }
}
