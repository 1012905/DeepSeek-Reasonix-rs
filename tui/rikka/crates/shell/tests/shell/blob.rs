use tui_model::{
    AdapterCommand, AdapterEvent, AdapterReply, AdapterReplyEnvelope, BLOB_CHUNK_BYTES, BlobRef,
    PromptDelivery, SessionId, caps,
};
use tui_shell::{Shell, ShellError};

use crate::support::{adapter, caps, meta, session_event};

#[test]
fn blob_chunks_pass_through_and_must_stay_contiguous() {
    let mut shell = Shell::new(adapter(), caps().with(caps::CHAT_IMAGES));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));

    let request = shell
        .get_blob(&session, "blob-1", 0, 4)
        .expect("images capability enables blob get");
    assert!(matches!(
        request.command,
        AdapterCommand::GetBlob {
            offset: 0,
            max_bytes: 4,
            ..
        }
    ));

    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::BlobChunk {
            bytes: vec![1, 2, 3],
            next_offset: Some(3),
        },
    });
    let chunk = change.blob.expect("chunk is passed through");
    assert_eq!(chunk.session, session);
    assert_eq!(chunk.blob, "blob-1");
    assert_eq!(chunk.offset, 0);
    assert_eq!(chunk.bytes, vec![1, 2, 3]);
    assert_eq!(chunk.next_offset, Some(3));
    assert!(change.last_error.is_none());

    let request = shell
        .get_blob(&session, "blob-1", 3, 4)
        .expect("next chunk is accepted");
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::BlobChunk {
            bytes: vec![4],
            next_offset: None,
        },
    });
    assert_eq!(change.blob.expect("final chunk").offset, 3);

    let request = shell.get_blob(&session, "blob-1", 4, 4).unwrap();
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::BlobChunk {
            bytes: vec![5],
            next_offset: Some(6),
        },
    });
    assert!(change.blob.is_none());
    assert!(matches!(change.last_error, Some(ShellError::ReplyMismatch)));
}

#[test]
fn blob_requests_use_the_default_chunk_and_replies_must_fit() {
    let mut shell = Shell::new(adapter(), caps().with(caps::CHAT_IMAGES));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));

    let request = shell.get_blob(&session, "blob-1", 0, 0).unwrap();
    assert!(matches!(
        request.command,
        AdapterCommand::GetBlob {
            max_bytes: BLOB_CHUNK_BYTES,
            ..
        }
    ));
    let request = shell.get_blob(&session, "blob-1", 0, u32::MAX).unwrap();
    assert!(matches!(
        request.command,
        AdapterCommand::GetBlob {
            max_bytes: BLOB_CHUNK_BYTES,
            ..
        }
    ));

    let request = shell.get_blob(&session, "blob-1", 0, 4).unwrap();
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::BlobChunk {
            bytes: vec![0; 5],
            next_offset: Some(5),
        },
    });
    assert!(change.blob.is_none());
    assert!(matches!(change.last_error, Some(ShellError::ReplyMismatch)));
}

#[test]
fn blob_get_accepts_attachment_capability_without_images() {
    let mut shell = Shell::new(adapter(), caps().with(caps::PROMPT_ATTACHMENTS));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));

    let request = shell
        .get_blob(&session, "blob-1", 0, 4)
        .expect("attachments capability enables blob get");
    assert!(matches!(
        request.command,
        AdapterCommand::GetBlob {
            offset: 0,
            max_bytes: 4,
            ..
        }
    ));
}

#[test]
fn blob_get_without_images_or_attachments_is_rejected() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        shell.get_blob(&session, "blob-1", 0, 1),
        Err(ShellError::CapabilityUnavailable("chat.images"))
    ));
}

fn attachment() -> BlobRef {
    BlobRef {
        id: "up-0123456789abcdef".to_owned(),
        mime: "image/png".to_owned(),
        size: 3,
        sha256: "a".repeat(64),
        name: None,
    }
}

#[test]
fn prompt_attachments_need_the_capability_and_ride_the_command() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        shell.prompt(
            &session,
            "hi".to_owned(),
            PromptDelivery::Steer,
            vec![attachment()]
        ),
        Err(ShellError::CapabilityUnavailable("prompt.attachments"))
    ));

    let mut shell = Shell::new(adapter(), caps().with(caps::PROMPT_ATTACHMENTS));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let request = shell
        .prompt(
            &session,
            "hi".to_owned(),
            PromptDelivery::Steer,
            vec![attachment()],
        )
        .expect("attachments capability enables the prompt");
    assert!(matches!(
        request.command,
        AdapterCommand::Prompt { attachments, .. } if attachments == vec![attachment()]
    ));
}

#[test]
fn blob_put_chunks_are_gated_and_acknowledged() {
    let mut shell = Shell::new(adapter(), caps());
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    assert!(matches!(
        shell.put_blob(&session, attachment(), 0, vec![1, 2, 3]),
        Err(ShellError::CapabilityUnavailable("prompt.attachments"))
    ));

    let mut shell = Shell::new(adapter(), caps().with(caps::PROMPT_ATTACHMENTS));
    let session = SessionId::new("s-1");
    shell.apply_event(session_event(
        1,
        AdapterEvent::SessionCreated { meta: meta("s-1") },
    ));
    let request = shell
        .put_blob(&session, attachment(), 0, vec![1, 2, 3])
        .expect("put blob");
    assert!(matches!(
        request.command,
        AdapterCommand::PutBlob {
            offset: 0,
            ref bytes,
            ..
        } if bytes == &vec![1, 2, 3]
    ));
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::BlobPut {
            next_offset: Some(3),
        },
    });
    let ack = change.blob_put.expect("ack is passed to the upload layer");
    assert_eq!(ack.session, session);
    assert_eq!(ack.blob, attachment().id);
    assert_eq!(ack.offset, 0);
    assert_eq!(ack.next_offset, Some(3));

    let request = shell
        .put_blob(&session, attachment(), 0, vec![1, 2])
        .expect("second chunk");
    let change = shell.apply_reply(AdapterReplyEnvelope {
        id: request.id,
        reply: AdapterReply::BlobPut {
            next_offset: Some(9),
        },
    });
    assert!(change.blob_put.is_none());
    assert!(matches!(change.last_error, Some(ShellError::ReplyMismatch)));
}
