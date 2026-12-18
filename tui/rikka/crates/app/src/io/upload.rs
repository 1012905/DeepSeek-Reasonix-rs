//! 附件上行：把草稿里的图片按 `blob.put` 分块推到适配器，全部就绪后才发 `prompt`
//!
//! 一次只推一块：一张收齐才开下一张，全部收齐才发提示词。单张失败重试一次，
//! 仍失败就中止整次发送；草稿、chip 与字节由调用方原样保留

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use tui_model::{
    AdapterRequest, BLOB_CHUNK_BYTES, BlobPutAck, BlobRef, CommandId, PromptDelivery, SessionId,
};
use tui_shell::Shell;
use tui_ui::{Attachment, shell_error, t, tf};

/// 上传层交回主循环的一步：继续推块、发提示词，或中止
pub(crate) enum UploadStep {
    Command(AdapterRequest),
    Prompt {
        session: SessionId,
        request: AdapterRequest,
    },
    Failed {
        session: SessionId,
        message: String,
    },
    Idle,
}

struct Job {
    blob: BlobRef,
    bytes: Arc<Vec<u8>>,
    offset: u64,
    /// 这张图已经重试过一次：再失败就中止整批
    retried: bool,
}

struct Batch {
    session: SessionId,
    text: String,
    delivery: PromptDelivery,
    /// 按草稿顺序排好的完整引用；上传全部收齐后随 `prompt` 一起发
    blobs: Vec<BlobRef>,
    queue: VecDeque<Job>,
}

#[derive(Default)]
pub(crate) struct Uploads {
    batch: Option<Batch>,
    current: Option<Job>,
    in_flight: Option<CommandId>,
    /// 本进程已收齐的 blob：同一张图再发一次不必重推
    uploaded: HashMap<(SessionId, String), (u64, String)>,
    /// 刚收齐的字节：主循环交给媒体缓存，回显缩略图直接命中
    completed: Vec<(SessionId, BlobRef, Arc<Vec<u8>>)>,
}

impl Uploads {
    pub fn new() -> Self {
        Self::default()
    }

    /// 开始一批附件。返回第一步（通常是一条 `blob.put`）
    pub fn begin(
        &mut self,
        shell: &mut Shell,
        session: &SessionId,
        text: String,
        delivery: PromptDelivery,
        attachments: Vec<Attachment>,
    ) -> UploadStep {
        let parts = attachments
            .into_iter()
            .map(|attachment| (attachment.mime(), attachment.shared_bytes()))
            .collect();
        self.begin_parts(shell, session, text, delivery, parts)
    }

    fn begin_parts(
        &mut self,
        shell: &mut Shell,
        session: &SessionId,
        text: String,
        delivery: PromptDelivery,
        attachments: Vec<(&'static str, Arc<Vec<u8>>)>,
    ) -> UploadStep {
        if self.batch.is_some() {
            return UploadStep::Failed {
                session: session.clone(),
                message: t("error.upload_busy").to_owned(),
            };
        }
        let mut blobs = Vec::with_capacity(attachments.len());
        let mut queue = VecDeque::new();
        let mut queued = HashSet::new();
        for (mime, bytes) in attachments {
            let sha256 = sha256_hex(&bytes);
            let id = format!("up-{}", &sha256[..16]);
            let blob = BlobRef {
                id: id.clone(),
                mime: mime.to_owned(),
                size: bytes.len() as u64,
                sha256,
                name: None,
            };
            blobs.push(blob.clone());
            if queued.contains(&id) {
                continue;
            }
            let known = self
                .uploaded
                .get(&(session.clone(), id.clone()))
                .is_some_and(|(size, hash)| *size == blob.size && *hash == blob.sha256);
            if !known {
                queued.insert(id);
                queue.push_back(Job {
                    blob,
                    bytes,
                    offset: 0,
                    retried: false,
                });
            }
        }
        self.batch = Some(Batch {
            session: session.clone(),
            text,
            delivery,
            blobs,
            queue,
        });
        self.issue(shell)
    }

    pub fn is_tracked(&self, command: CommandId) -> bool {
        self.in_flight == Some(command)
    }

    /// 取走刚收齐的附件字节：调用方负责交给回显缓存或直接丢弃
    pub fn take_completed(&mut self) -> Vec<(SessionId, BlobRef, Arc<Vec<u8>>)> {
        std::mem::take(&mut self.completed)
    }

    /// 一块被收下：推进偏移，收齐一张就换下一张，全部收齐就发提示词
    pub fn on_ack(&mut self, shell: &mut Shell, ack: BlobPutAck) -> UploadStep {
        self.in_flight = None;
        let Some(batch) = self.batch.as_ref() else {
            return UploadStep::Idle;
        };
        let Some(job) = self.current.as_mut() else {
            return self.abort("unexpected upload acknowledgement".to_owned());
        };
        if ack.session != batch.session || ack.blob != job.blob.id || ack.offset != job.offset {
            return self.abort("upload acknowledgement does not match the request".to_owned());
        }
        let total = job.bytes.len() as u64;
        job.offset = ack.next_offset.unwrap_or(total);
        if job.offset > total {
            return self.abort("upload acknowledgement exceeds the blob".to_owned());
        }
        if job.offset == total {
            self.finish_current();
        }
        self.issue(shell)
    }

    /// 一条上传命令失败：同一张图重试一次，再失败就中止
    pub fn on_failed(&mut self, shell: &mut Shell, message: String) -> UploadStep {
        self.in_flight = None;
        let Some(job) = self.current.as_mut() else {
            return UploadStep::Idle;
        };
        if !job.retried {
            job.retried = true;
            // 适配器失败会整份丢弃（协议 §10），重试只能从首块重来
            job.offset = 0;
            return self.issue(shell);
        }
        self.abort(message)
    }

    /// 会话被删：整批丢弃，迟到的应答按未知处理
    pub fn forget_session(&mut self, session: &SessionId) {
        if self
            .batch
            .as_ref()
            .is_some_and(|batch| &batch.session == session)
        {
            self.batch = None;
            self.current = None;
            self.in_flight = None;
        }
        self.uploaded.retain(|(owner, _), _| owner != session);
        self.completed.retain(|(owner, _, _)| owner != session);
    }

    fn finish_current(&mut self) {
        let Some(job) = self.current.take() else {
            return;
        };
        let Some(session) = self.batch.as_ref().map(|batch| batch.session.clone()) else {
            return;
        };
        self.uploaded.insert(
            (session.clone(), job.blob.id.clone()),
            (job.blob.size, job.blob.sha256.clone()),
        );
        self.completed.push((session, job.blob, job.bytes));
    }

    fn issue(&mut self, shell: &mut Shell) -> UploadStep {
        loop {
            if self.current.is_none() {
                let Some(batch) = self.batch.as_mut() else {
                    return UploadStep::Idle;
                };
                match batch.queue.pop_front() {
                    Some(job) => self.current = Some(job),
                    None => {
                        let Some(batch) = self.batch.take() else {
                            return UploadStep::Idle;
                        };
                        return match shell.prompt(
                            &batch.session,
                            batch.text,
                            batch.delivery,
                            batch.blobs,
                        ) {
                            Ok(request) => UploadStep::Prompt {
                                session: batch.session,
                                request,
                            },
                            Err(error) => UploadStep::Failed {
                                session: batch.session,
                                message: shell_error(&error),
                            },
                        };
                    }
                }
            }
            let Some(job) = self.current.as_ref() else {
                return UploadStep::Idle;
            };
            if job.offset >= job.bytes.len() as u64 {
                self.finish_current();
                continue;
            }
            let start = job.offset as usize;
            let end = (start + BLOB_CHUNK_BYTES as usize).min(job.bytes.len());
            let blob = job.blob.clone();
            let chunk = job.bytes[start..end].to_vec();
            let session = match self.batch.as_ref() {
                Some(batch) => batch.session.clone(),
                None => return UploadStep::Idle,
            };
            return match shell.put_blob(&session, blob, start as u64, chunk) {
                Ok(request) => {
                    self.in_flight = Some(request.id);
                    UploadStep::Command(request)
                }
                Err(error) => self.abort(shell_error(&error)),
            };
        }
    }

    fn abort(&mut self, message: String) -> UploadStep {
        self.current = None;
        self.in_flight = None;
        let Some(batch) = self.batch.take() else {
            return UploadStep::Idle;
        };
        UploadStep::Failed {
            session: batch.session,
            message: tf("error.upload_failed", &[("detail", &message)]),
        }
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_model::{
        AdapterCommand, AdapterEvent, AdapterInfo, CapabilitySet, EventNotification, Seq,
        SessionMeta, SessionStatus, caps,
    };

    fn shell() -> (Shell, SessionId) {
        let mut shell = Shell::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            CapabilitySet::new()
                .with(caps::CHAT_STREAM)
                .with(caps::PROMPT_SEND)
                .with(caps::PROMPT_ATTACHMENTS),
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

    fn put_parts(step: &UploadStep) -> (&AdapterCommand, tui_model::CommandId) {
        match step {
            UploadStep::Command(request) => (&request.command, request.id),
            _ => panic!("expected an upload command"),
        }
    }

    #[test]
    fn a_large_blob_splits_into_chunks_and_the_prompt_goes_last() {
        let (mut shell, session) = shell();
        let bytes = Arc::new(vec![7u8; BLOB_CHUNK_BYTES as usize + 1024]);
        let mut uploads = Uploads::new();
        let first = uploads.begin_parts(
            &mut shell,
            &session,
            "look".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", Arc::clone(&bytes))],
        );
        let (command, first_id) = put_parts(&first);
        let AdapterCommand::PutBlob {
            blob,
            offset,
            bytes: chunk,
            ..
        } = command
        else {
            panic!("{command:?}");
        };
        assert_eq!(*offset, 0);
        assert_eq!(chunk.len(), BLOB_CHUNK_BYTES as usize);
        let blob_id = blob.clone();
        assert!(uploads.is_tracked(first_id));

        let second = uploads.on_ack(
            &mut shell,
            BlobPutAck {
                session: session.clone(),
                blob: blob_id.clone(),
                offset: 0,
                next_offset: Some(u64::from(BLOB_CHUNK_BYTES)),
            },
        );
        let (command, _) = put_parts(&second);
        let AdapterCommand::PutBlob {
            offset,
            bytes: chunk,
            ..
        } = command
        else {
            panic!("{command:?}");
        };
        assert_eq!(*offset, u64::from(BLOB_CHUNK_BYTES));
        assert_eq!(chunk.len(), 1024);

        let done = uploads.on_ack(
            &mut shell,
            BlobPutAck {
                session: session.clone(),
                blob: blob_id.clone(),
                offset: u64::from(BLOB_CHUNK_BYTES),
                next_offset: None,
            },
        );
        let UploadStep::Prompt {
            session: target,
            request,
        } = done
        else {
            panic!("expected the prompt step");
        };
        assert_eq!(target, session);
        let AdapterCommand::Prompt {
            text, attachments, ..
        } = request.command
        else {
            panic!("expected prompt");
        };
        assert_eq!(text, "look");
        assert_eq!(attachments.len(), 1);
        assert_eq!(attachments[0].id, blob_id);
        assert_eq!(attachments[0].size, bytes.len() as u64);

        let completed = uploads.take_completed();
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].1.id, blob_id);
        assert_eq!(&completed[0].2[..], &bytes[..]);
    }

    #[test]
    fn a_blob_uploaded_by_this_process_is_not_uploaded_again() {
        let (mut shell, session) = shell();
        let bytes = Arc::new(vec![1u8, 2, 3]);
        let mut uploads = Uploads::new();
        let first = uploads.begin_parts(
            &mut shell,
            &session,
            "one".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", Arc::clone(&bytes))],
        );
        let (command, _) = put_parts(&first);
        let AdapterCommand::PutBlob { blob, .. } = command else {
            panic!("{command:?}");
        };
        let blob_id = blob.clone();
        let done = uploads.on_ack(
            &mut shell,
            BlobPutAck {
                session: session.clone(),
                blob: blob_id.clone(),
                offset: 0,
                next_offset: None,
            },
        );
        assert!(matches!(done, UploadStep::Prompt { .. }));

        // 同一张图再发一次：直接发提示词，不再重推字节
        let again = uploads.begin_parts(
            &mut shell,
            &session,
            "two".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", bytes)],
        );
        let UploadStep::Prompt { request, .. } = again else {
            panic!("expected the prompt step");
        };
        let AdapterCommand::Prompt { attachments, .. } = request.command else {
            panic!("expected prompt");
        };
        assert_eq!(attachments[0].id, blob_id);
    }

    #[test]
    fn a_failed_image_is_retried_once_then_the_batch_aborts() {
        let (mut shell, session) = shell();
        let bytes = Arc::new(vec![9u8; 8]);
        let mut uploads = Uploads::new();
        let first = uploads.begin_parts(
            &mut shell,
            &session,
            "look".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", Arc::clone(&bytes))],
        );
        let (command, first_id) = put_parts(&first);
        let AdapterCommand::PutBlob { blob, offset, .. } = command else {
            panic!("{command:?}");
        };
        assert_eq!(*offset, 0);
        let blob_id = blob.clone();

        let retry = uploads.on_failed(&mut shell, "boom".to_owned());
        let (command, retry_id) = put_parts(&retry);
        let AdapterCommand::PutBlob {
            blob: retry_blob,
            offset: retry_offset,
            ..
        } = command
        else {
            panic!("{command:?}");
        };
        assert_ne!(retry_id, first_id);
        assert_eq!(retry_blob, &blob_id);
        assert_eq!(*retry_offset, 0);

        let failed = uploads.on_failed(&mut shell, "boom".to_owned());
        let UploadStep::Failed { message, .. } = failed else {
            panic!("expected failure");
        };
        assert!(message.contains("boom"), "{message}");

        // 中止后可以重新开始同一批
        let again = uploads.begin_parts(
            &mut shell,
            &session,
            "look".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", bytes)],
        );
        assert!(matches!(again, UploadStep::Command(_)));
    }

    #[test]
    fn a_mid_blob_failure_restarts_from_the_first_chunk() {
        let (mut shell, session) = shell();
        let bytes = Arc::new(vec![3u8; BLOB_CHUNK_BYTES as usize + 8]);
        let mut uploads = Uploads::new();
        let first = uploads.begin_parts(
            &mut shell,
            &session,
            "look".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", Arc::clone(&bytes))],
        );
        let (command, _) = put_parts(&first);
        let AdapterCommand::PutBlob { blob, .. } = command else {
            panic!("{command:?}");
        };
        let blob_id = blob.clone();

        // 首块收下、第二块失败：适配器会整份丢弃，重试只能从首块重来
        let second = uploads.on_ack(
            &mut shell,
            BlobPutAck {
                session: session.clone(),
                blob: blob_id.clone(),
                offset: 0,
                next_offset: Some(u64::from(BLOB_CHUNK_BYTES)),
            },
        );
        let (command, _) = put_parts(&second);
        let AdapterCommand::PutBlob { offset, .. } = command else {
            panic!("{command:?}");
        };
        assert_eq!(*offset, u64::from(BLOB_CHUNK_BYTES));

        let retry = uploads.on_failed(&mut shell, "boom".to_owned());
        let (command, _) = put_parts(&retry);
        let AdapterCommand::PutBlob { blob, offset, .. } = command else {
            panic!("{command:?}");
        };
        assert_eq!(blob, &blob_id);
        assert_eq!(*offset, 0);
    }

    #[test]
    fn a_second_batch_is_refused_while_one_is_in_flight() {
        let (mut shell, session) = shell();
        let mut uploads = Uploads::new();
        let first = uploads.begin_parts(
            &mut shell,
            &session,
            "one".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", Arc::new(vec![1, 2, 3]))],
        );
        assert!(matches!(first, UploadStep::Command(_)));
        let second = uploads.begin_parts(
            &mut shell,
            &session,
            "two".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", Arc::new(vec![4, 5, 6]))],
        );
        let UploadStep::Failed { message, .. } = second else {
            panic!("expected busy");
        };
        assert!(message.contains("还在上传"), "{message}");
        uploads.forget_session(&session);
        assert!(
            matches!(
                uploads.begin_parts(
                    &mut shell,
                    &session,
                    "three".to_owned(),
                    PromptDelivery::Steer,
                    vec![("image/png", Arc::new(vec![7]))],
                ),
                UploadStep::Command(_)
            ),
            "forgetting the session must release the batch"
        );
    }

    #[test]
    fn a_mismatched_acknowledgement_aborts_the_batch() {
        let (mut shell, session) = shell();
        let mut uploads = Uploads::new();
        let first = uploads.begin_parts(
            &mut shell,
            &session,
            "look".to_owned(),
            PromptDelivery::Steer,
            vec![("image/png", Arc::new(vec![1, 2, 3]))],
        );
        let (command, _) = put_parts(&first);
        let AdapterCommand::PutBlob { blob, .. } = command else {
            panic!("{command:?}");
        };
        let failed = uploads.on_ack(
            &mut shell,
            BlobPutAck {
                session: session.clone(),
                blob: blob.clone(),
                offset: 4,
                next_offset: None,
            },
        );
        assert!(matches!(failed, UploadStep::Failed { .. }));
    }
}
