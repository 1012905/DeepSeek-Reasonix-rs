//! Session-scoped blob fetching with chunk reassembly and a byte-bounded cache.

use std::collections::HashMap;
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tui_cache::{Cached, Class, Scope};
use tui_media::BLOB_CHUNK_BYTES;
use tui_model::{AdapterRequest, BlobChunk, BlobRef, CommandId, SessionId};
use tui_shell::Shell;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BlobKey {
    session: SessionId,
    id: String,
    sha256: String,
    size: u64,
}

impl BlobKey {
    fn new(session: &SessionId, blob: &BlobRef) -> Self {
        Self {
            session: session.clone(),
            id: blob.id.clone(),
            sha256: blob.sha256.clone(),
            size: blob.size,
        }
    }

    fn lookup(session: &SessionId, id: &str) -> (SessionId, String) {
        (session.clone(), id.to_owned())
    }
}

struct Fetch {
    blob: BlobRef,
    offset: u64,
    bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub enum BlobProgress {
    Command(AdapterRequest),
    Ready {
        session: SessionId,
        blob: BlobRef,
        bytes: Arc<Vec<u8>>,
    },
    Pending,
}

#[derive(Debug, Clone)]
pub struct BlobFailureContext {
    pub session: SessionId,
    pub blob: BlobRef,
    pub message: String,
}

#[derive(Debug, Clone)]
pub enum BlobFailure {
    Context(Box<BlobFailureContext>),
    None,
}

pub struct BlobClient {
    cache: Cached<BlobKey, Arc<Vec<u8>>>,
    fetches: HashMap<BlobKey, Fetch>,
    by_blob: HashMap<(SessionId, String), BlobKey>,
    in_flight: HashMap<CommandId, BlobKey>,
    max_blob_bytes: u64,
}

impl BlobClient {
    pub fn new(max_blob_bytes: u64) -> Self {
        Self {
            cache: Cached::new(Class::Blob, blob_scope, blob_bytes),
            fetches: HashMap::new(),
            by_blob: HashMap::new(),
            in_flight: HashMap::new(),
            max_blob_bytes,
        }
    }

    /// 会话被删除：缓存与在途拉取一起丢掉，迟到的分块按未知处理
    pub fn forget_session(&mut self, session: &SessionId) {
        self.cache.clear_scope(&Scope::session(session.as_str()));
        self.fetches.retain(|key, _| key.session != *session);
        self.by_blob.retain(|(owner, _), _| owner != session);
        self.in_flight.retain(|_, key| key.session != *session);
    }

    /// 本地上行收齐的字节：回显直接命中，不必再走 `blob.get`
    pub fn remember(&mut self, session: &SessionId, blob: &BlobRef, bytes: Arc<Vec<u8>>) {
        self.cache.insert(BlobKey::new(session, blob), bytes);
    }

    /// Returns cached bytes immediately, starts a fetch, or reports that one is
    /// already running. The caller sends `BlobProgress::Command`.
    pub fn fetch(
        &mut self,
        shell: &mut Shell,
        session: &SessionId,
        blob: &BlobRef,
    ) -> Result<BlobProgress, BlobFailure> {
        let key = BlobKey::new(session, blob);
        if let Some(bytes) = self.cache.get(&key) {
            return Ok(BlobProgress::Ready {
                session: session.clone(),
                blob: blob.clone(),
                bytes,
            });
        }
        if self
            .by_blob
            .contains_key(&BlobKey::lookup(session, &blob.id))
        {
            return Ok(BlobProgress::Pending);
        }
        if blob.size > self.max_blob_bytes {
            return Err(failure(
                session,
                blob,
                format!(
                    "blob {} exceeds the {}-byte limit",
                    blob.display_name(),
                    self.max_blob_bytes
                ),
            ));
        }
        let request = match shell.get_blob(session, &blob.id, 0, BLOB_CHUNK_BYTES) {
            Ok(request) => request,
            Err(error) => return Err(failure(session, blob, error.to_string())),
        };
        self.fetches.insert(
            key.clone(),
            Fetch {
                blob: blob.clone(),
                offset: 0,
                bytes: Vec::new(),
            },
        );
        self.by_blob
            .insert(BlobKey::lookup(session, &blob.id), key.clone());
        self.in_flight.insert(request.id, key);
        Ok(BlobProgress::Command(request))
    }

    pub fn on_chunk(
        &mut self,
        shell: &mut Shell,
        chunk: BlobChunk,
    ) -> Result<BlobProgress, BlobFailure> {
        let lookup = BlobKey::lookup(&chunk.session, &chunk.blob);
        let Some(key) = self.by_blob.get(&lookup).cloned() else {
            return Err(failure(
                &chunk.session,
                &BlobRef {
                    id: chunk.blob.clone(),
                    mime: String::new(),
                    size: 0,
                    sha256: String::new(),
                    name: None,
                },
                "unexpected blob chunk".to_owned(),
            ));
        };
        if !self.fetches.contains_key(&key) {
            return Err(self.abort(&key, "missing blob fetch".to_owned()));
        }
        let outcome = {
            let fetch = self.fetches.get_mut(&key).expect("checked above");
            if chunk.offset != fetch.offset {
                Err(format!(
                    "blob {} offset {} does not follow {}",
                    chunk.blob, chunk.offset, fetch.offset
                ))
            } else {
                let total = fetch.bytes.len() as u64 + chunk.bytes.len() as u64;
                if total > fetch.blob.size {
                    Err(format!("blob {} exceeds its declared size", chunk.blob))
                } else {
                    fetch.bytes.extend_from_slice(&chunk.bytes);
                    fetch.offset = chunk
                        .next_offset
                        .unwrap_or(fetch.offset + chunk.bytes.len() as u64);
                    Ok((
                        fetch.blob.size,
                        fetch.blob.clone(),
                        chunk.next_offset,
                        fetch.bytes.len(),
                    ))
                }
            }
        };
        let (expected_size, blob, next_offset, received) =
            outcome.map_err(|message| self.abort(&key, message))?;

        if let Some(next_offset) = next_offset {
            let request =
                match shell.get_blob(&chunk.session, &chunk.blob, next_offset, BLOB_CHUNK_BYTES) {
                    Ok(request) => request,
                    Err(error) => {
                        return Err(self.abort(&key, error.to_string()));
                    }
                };
            self.in_flight.insert(request.id, key);
            return Ok(BlobProgress::Command(request));
        }

        if received as u64 != expected_size {
            return Err(self.abort(
                &key,
                format!(
                    "blob {} size {} does not match declared {expected_size}",
                    chunk.blob, received
                ),
            ));
        }
        let Some(fetch) = self.fetches.remove(&key) else {
            return Err(failure(
                &chunk.session,
                &blob,
                "missing blob fetch".to_owned(),
            ));
        };
        self.by_blob.remove(&lookup);
        if sha256_hex(&fetch.bytes) != blob.sha256.to_lowercase() {
            return Err(failure(
                &chunk.session,
                &blob,
                format!("blob {} failed sha256 verification", chunk.blob),
            ));
        }
        let bytes = Arc::new(fetch.bytes);
        self.cache.insert(key, Arc::clone(&bytes));
        Ok(BlobProgress::Ready {
            session: chunk.session,
            blob,
            bytes,
        })
    }

    /// Called when a shell reply failed or timed out: abort the matching fetch.
    pub fn fail_command(&mut self, command: CommandId) -> BlobFailure {
        let Some(key) = self.in_flight.remove(&command) else {
            return BlobFailure::None;
        };
        self.abort(&key, String::new())
    }

    pub fn is_tracked(&self, command: CommandId) -> bool {
        self.in_flight.contains_key(&command)
    }

    pub fn forget_command(&mut self, command: CommandId) {
        self.in_flight.remove(&command);
    }

    fn abort(&mut self, key: &BlobKey, message: String) -> BlobFailure {
        self.in_flight.retain(|_, in_flight| in_flight != key);
        self.by_blob.remove(&BlobKey::lookup(&key.session, &key.id));
        let blob = self
            .fetches
            .remove(key)
            .map(|fetch| fetch.blob)
            .unwrap_or_else(|| BlobRef {
                id: key.id.clone(),
                mime: String::new(),
                size: key.size,
                sha256: key.sha256.clone(),
                name: None,
            });
        BlobFailure::Context(Box::new(BlobFailureContext {
            session: key.session.clone(),
            blob,
            message,
        }))
    }
}

/// 归属：blob 字节只属于产生它的会话
fn blob_scope(key: &BlobKey, _bytes: &Arc<Vec<u8>>) -> Scope {
    Scope::session(key.session.as_str())
}

fn blob_bytes(bytes: &Arc<Vec<u8>>) -> u64 {
    bytes.len() as u64
}

fn failure(session: &SessionId, blob: &BlobRef, message: String) -> BlobFailure {
    BlobFailure::Context(Box::new(BlobFailureContext {
        session: session.clone(),
        blob: blob.clone(),
        message,
    }))
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_model::{
        AdapterEvent, AdapterInfo, CapabilitySet, EventNotification, Seq, SessionMeta,
        SessionStatus, caps,
    };

    fn shell_with_session() -> (Shell, SessionId) {
        let mut shell = Shell::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            CapabilitySet::new().with(caps::CHAT_IMAGES),
        );
        let session = SessionId::new("s-1");
        shell.apply_event(EventNotification::session(
            Seq(1),
            AdapterEvent::SessionCreated {
                meta: SessionMeta {
                    id: session.clone(),
                    title: "one".to_owned(),
                    cwd: None,
                    status: SessionStatus::Idle,
                    updated_at_ms: 0,
                    model: None,
                    agent: None,
                    effort: None,
                    permission: None,
                },
            },
        ));
        (shell, session)
    }

    fn blob(bytes: &[u8]) -> BlobRef {
        BlobRef {
            id: "blob-1".to_owned(),
            mime: "image/png".to_owned(),
            size: bytes.len() as u64,
            sha256: sha256_hex(bytes),
            name: Some("one.png".to_owned()),
        }
    }

    #[test]
    fn reassembles_chunks_and_verifies_sha256() {
        let (mut shell, session) = shell_with_session();
        let blob = blob(&[1, 2, 3]);
        let mut client = BlobClient::new(1024);
        let BlobProgress::Command(first) = client.fetch(&mut shell, &session, &blob).unwrap()
        else {
            panic!("expected a first command");
        };
        assert!(matches!(
            first.command,
            tui_model::AdapterCommand::GetBlob { .. }
        ));

        let BlobProgress::Command(next) = client
            .on_chunk(
                &mut shell,
                BlobChunk {
                    session: session.clone(),
                    blob: "blob-1".to_owned(),
                    offset: 0,
                    bytes: vec![1, 2],
                    next_offset: Some(2),
                },
            )
            .unwrap()
        else {
            panic!("expected a follow-up command");
        };
        assert!(matches!(
            next.command,
            tui_model::AdapterCommand::GetBlob { .. }
        ));

        let BlobProgress::Ready { bytes, .. } = client
            .on_chunk(
                &mut shell,
                BlobChunk {
                    session: session.clone(),
                    blob: "blob-1".to_owned(),
                    offset: 2,
                    bytes: vec![3],
                    next_offset: None,
                },
            )
            .unwrap()
        else {
            panic!("expected completed bytes");
        };
        assert_eq!(&bytes[..], &[1, 2, 3]);

        let BlobProgress::Ready { bytes, .. } = client.fetch(&mut shell, &session, &blob).unwrap()
        else {
            panic!("cache hit expected");
        };
        assert_eq!(&bytes[..], &[1, 2, 3]);
    }

    #[test]
    fn a_remembered_upload_hits_the_cache() {
        let (mut shell, session) = shell_with_session();
        let bytes = vec![1, 2, 3];
        let blob = blob(&bytes);
        let mut client = BlobClient::new(1024);
        client.remember(&session, &blob, Arc::new(bytes.clone()));

        let progress = client
            .fetch(&mut shell, &session, &blob)
            .expect("cached fetch");
        let BlobProgress::Ready { bytes: cached, .. } = progress else {
            panic!("remembered bytes must hit the cache");
        };
        assert_eq!(&cached[..], &bytes[..]);
    }

    #[test]
    fn a_bad_hash_fails_the_fetch() {
        let (mut shell, session) = shell_with_session();
        let bad = BlobRef {
            id: "blob-bad".to_owned(),
            mime: "image/png".to_owned(),
            size: 1,
            sha256: "0".repeat(64),
            name: None,
        };
        let mut client = BlobClient::new(1024);
        let _ = client.fetch(&mut shell, &session, &bad).unwrap();
        let error = client
            .on_chunk(
                &mut shell,
                BlobChunk {
                    session,
                    blob: "blob-bad".to_owned(),
                    offset: 0,
                    bytes: vec![1],
                    next_offset: None,
                },
            )
            .expect_err("sha mismatch must fail");
        let BlobFailure::Context(context) = error else {
            panic!("expected failure context");
        };
        assert!(context.message.contains("sha256"));
    }
}
