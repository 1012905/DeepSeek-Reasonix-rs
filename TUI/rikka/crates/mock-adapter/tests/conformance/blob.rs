//! `blob.put` 上行：分块推进、声明核对、限额与 prompt 引用

use sha2::{Digest, Sha256};
use tui_model::{BlobRef, ContentBlock, PromptDelivery, SessionId};
use tui_protocol::{
    AttachHistory, BlobPutParams, BlobPutResult, Limits, PromptParams, PromptResult, ResponseError,
    SessionAttachParams, encode_base64, method,
};

use crate::client::{Client, create};

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn blob(bytes: &[u8]) -> BlobRef {
    BlobRef {
        id: format!("up-{}", &sha256_hex(bytes)[..16]),
        mime: "image/png".to_owned(),
        size: bytes.len() as u64,
        sha256: sha256_hex(bytes),
        name: Some("clip.png".to_owned()),
    }
}

fn put(
    client: &mut Client,
    id: &str,
    session: &SessionId,
    blob: &BlobRef,
    offset: u64,
    bytes: &[u8],
) -> Result<BlobPutResult, ResponseError> {
    let params = BlobPutParams {
        session: session.clone(),
        blob: blob.id.clone(),
        mime: blob.mime.clone(),
        size: blob.size,
        sha256: blob.sha256.clone(),
        name: blob.name.clone(),
        offset,
        bytes_b64: encode_base64(bytes),
    };
    let value = client.call(id, method::BLOB_PUT, &params)?;
    Ok(serde_json::from_value(value).expect("put result"))
}

fn prompt(
    client: &mut Client,
    id: &str,
    session: &SessionId,
    text: &str,
    attachments: Vec<BlobRef>,
) -> Result<PromptResult, ResponseError> {
    let value = client.call(
        id,
        method::PROMPT,
        &PromptParams {
            session: session.clone(),
            text: text.to_owned(),
            delivery: PromptDelivery::Steer,
            attachments,
        },
    )?;
    Ok(serde_json::from_value(value).expect("prompt result"))
}

#[test]
fn one_chunk_upload_round_trips_and_the_prompt_carries_it() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-1").session;
    let bytes = b"png-bytes";
    let attachment = blob(bytes);

    put(&mut client, "put-1", &session, &attachment, 0, bytes).expect("upload");
    let result = prompt(
        &mut client,
        "prompt-1",
        &session,
        "image-input",
        vec![attachment.clone()],
    )
    .expect("prompt accepts the uploaded attachment");
    assert!(!result.turn.as_str().is_empty());

    let mut saw_image = false;
    let mut echoed_attachments = Vec::new();
    loop {
        let event = client.wait_for_event(|event| event.event.session_id() == Some(&session));
        match event.event {
            tui_model::AdapterEvent::UserMessage { attachments, .. } => {
                echoed_attachments = attachments;
            }
            tui_model::AdapterEvent::ContentDelta {
                block: ContentBlock::Image { blob, call_id },
                ..
            } => {
                assert_eq!(blob.id, attachment.id);
                assert!(call_id.is_none());
                saw_image = true;
            }
            tui_model::AdapterEvent::TurnCompleted { .. } => break,
            _ => {}
        }
    }
    assert!(saw_image, "the image-input script must echo the attachment");
    assert_eq!(echoed_attachments, vec![attachment.clone()]);

    // 重放也要带附件引用：attach 历史里的 user_message 原样回显
    let history: AttachHistory = serde_json::from_value(
        client
            .call(
                "attach-1",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.clone(),
                    cursor: None,
                    limit: None,
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let replayed = history
        .events
        .iter()
        .find_map(|entry| match &entry.event {
            tui_model::AdapterEvent::UserMessage { attachments, .. } => Some(attachments.clone()),
            _ => None,
        })
        .expect("replayed user message");
    assert_eq!(replayed, vec![attachment]);
}

#[test]
fn chunks_must_start_at_zero_and_follow_each_other() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-1").session;
    let bytes = vec![7u8; 300];
    let attachment = blob(&bytes);

    let error = put(&mut client, "put-1", &session, &attachment, 1, &bytes[..10])
        .expect_err("first chunk must start at zero");
    assert!(error.message.contains("start at 0"), "{error:?}");

    put(
        &mut client,
        "put-2",
        &session,
        &attachment,
        0,
        &bytes[..100],
    )
    .expect("first chunk accepted");
    let error = put(
        &mut client,
        "put-3",
        &session,
        &attachment,
        200,
        &bytes[..100],
    )
    .expect_err("offset must follow the received bytes");
    assert!(error.message.contains("does not follow"), "{error:?}");
}

#[test]
fn a_sha_mismatch_discards_the_upload() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-1").session;
    let bytes = b"abc";
    let mut attachment = blob(bytes);
    attachment.sha256 = "0".repeat(64);

    let error = put(&mut client, "put-1", &session, &attachment, 0, bytes)
        .expect_err("sha mismatch must fail");
    assert!(error.message.contains("sha256"), "{error:?}");

    let error = prompt(
        &mut client,
        "prompt-1",
        &session,
        "image-input",
        vec![attachment],
    )
    .expect_err("the prompt cannot reference a discarded upload");
    assert!(error.message.contains("was not uploaded"), "{error:?}");
}

#[test]
fn oversize_uploads_are_rejected_up_front() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-1").session;
    let mut attachment = blob(b"x");
    attachment.size = Limits::default().max_blob_bytes + 1;

    let error = put(&mut client, "put-1", &session, &attachment, 0, b"x")
        .expect_err("size over the limit must fail");
    assert!(error.message.contains("limit"), "{error:?}");
}

#[test]
fn a_prompt_before_the_upload_completes_is_rejected() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-1").session;
    let bytes = b"0123456789";
    let attachment = blob(bytes);

    put(&mut client, "put-1", &session, &attachment, 0, &bytes[..4])
        .expect("partial chunk accepted");
    let error = prompt(
        &mut client,
        "prompt-1",
        &session,
        "image-input",
        vec![attachment.clone()],
    )
    .expect_err("an incomplete upload cannot be referenced");
    assert!(error.message.contains("was not uploaded"), "{error:?}");

    put(&mut client, "put-2", &session, &attachment, 4, &bytes[4..])
        .expect("the remainder completes the upload");
    prompt(
        &mut client,
        "prompt-2",
        &session,
        "image-input",
        vec![attachment],
    )
    .expect("complete upload is accepted");
}

#[test]
fn uploads_need_the_attachment_capability() {
    let mut client = Client::spawn("full", &["--disable", "prompt.attachments"]);
    client.initialize();
    let session = create(&mut client, "create-1").session;
    let bytes = b"abc";
    let attachment = blob(bytes);

    let error =
        put(&mut client, "put-1", &session, &attachment, 0, bytes).expect_err("capability gate");
    assert!(error.message.contains("prompt.attachments"), "{error:?}");
    let error = prompt(
        &mut client,
        "prompt-1",
        &session,
        "image-input",
        vec![attachment],
    )
    .expect_err("the prompt also needs the capability");
    assert!(error.message.contains("prompt.attachments"), "{error:?}");
}

#[test]
fn non_image_mime_is_rejected() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-1").session;
    let bytes = b"text";
    let mut attachment = blob(bytes);
    attachment.mime = "text/plain".to_owned();

    let error = put(&mut client, "put-1", &session, &attachment, 0, bytes)
        .expect_err("non-image mime must fail");
    assert!(error.message.contains("mime"), "{error:?}");
}
