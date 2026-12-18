//! 内容块与媒体：工具/差异/图片、大图分块与 blob 门禁

use tui_model::{AdapterEvent, ContentBlock, DiffStatus, PromptDelivery};
use tui_protocol::{
    AttachHistory, BlobGetParams, BlobGetResult, PromptParams, PromptResult, SessionAttachParams,
    decode_base64, error_code, method,
};

use crate::client::{Client, create};

#[test]
fn tool_diff_and_image_blocks() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-blocks");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-tool",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "tool echo".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let tool_call = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::ToolCall { .. },
                ..
            }
        )
    });
    assert!(matches!(
        tool_call.event,
        AdapterEvent::ContentDelta {
            block: ContentBlock::ToolCall { .. },
            ..
        }
    ));
    client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::ToolResult { .. },
                ..
            }
        )
    });
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-diff",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "diff now".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let diff = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Diff { .. },
                ..
            }
        )
    });
    let first = match diff.event {
        AdapterEvent::ContentDelta {
            block:
                ContentBlock::Diff {
                    call_id,
                    path,
                    status,
                    additions,
                    deletions,
                    ..
                },
            ..
        } => (call_id, path, status, additions, deletions),
        _ => unreachable!(),
    };
    assert!(
        first
            .0
            .as_deref()
            .is_some_and(|id| id.starts_with("call-diff-")),
        "diff carries the tool call id"
    );
    assert_eq!(first.1, "mock.txt");
    assert_eq!(first.2, DiffStatus::Modified);
    assert_eq!(first.3, Some(1));
    assert_eq!(first.4, Some(1));

    let added = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Diff { .. },
                ..
            }
        )
    });
    let second = match added.event {
        AdapterEvent::ContentDelta {
            block:
                ContentBlock::Diff {
                    call_id,
                    path,
                    status,
                    additions,
                    deletions,
                    ..
                },
            ..
        } => (call_id, path, status, additions, deletions),
        _ => unreachable!(),
    };
    assert_eq!(second.0, first.0, "both files point at the same tool call");
    assert_eq!(second.1, "mock-new.txt");
    assert_eq!(second.2, DiffStatus::Added);
    assert_eq!(second.3, Some(2));
    assert_eq!(second.4, Some(0));
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-image",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "image now".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let image = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Image { .. },
                ..
            }
        )
    });
    let blob = match image.event {
        AdapterEvent::ContentDelta {
            block: ContentBlock::Image { blob, .. },
            ..
        } => blob,
        _ => unreachable!(),
    };
    assert_eq!(blob.id, "blob-pixel");
    assert_eq!(blob.mime, "image/png");
    assert_eq!(blob.sha256.len(), 64);
    assert_eq!(blob.display_name(), "pixel.png");

    let expected = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/pixel.png"))
        .expect("fixture exists");
    assert_eq!(blob.size, expected.len() as u64);

    let mut fetched = Vec::new();
    let mut offset = 0;
    loop {
        let result: BlobGetResult = serde_json::from_value(
            client
                .call(
                    &format!("blob-{offset}"),
                    method::BLOB_GET,
                    &BlobGetParams {
                        session: session.session.clone(),
                        blob: blob.id.clone(),
                        offset,
                        max_bytes: 20,
                    },
                )
                .unwrap(),
        )
        .unwrap();
        let chunk = decode_base64(&result.bytes_b64).expect("valid chunk base64");
        fetched.extend_from_slice(&chunk);
        match result.next_offset {
            Some(next) => {
                assert_eq!(next, offset + chunk.len() as u64);
                offset = next;
            }
            None => break,
        }
    }
    assert_eq!(fetched, expected);

    let error = client
        .call(
            "blob-unknown",
            method::BLOB_GET,
            &BlobGetParams {
                session: session.session.clone(),
                blob: "missing".to_owned(),
                offset: 0,
                max_bytes: 8,
            },
        )
        .expect_err("unknown blob is rejected");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);

    let error = client
        .call(
            "blob-offset",
            method::BLOB_GET,
            &BlobGetParams {
                session: session.session.clone(),
                blob: blob.id.clone(),
                offset: blob.size + 1,
                max_bytes: 8,
            },
        )
        .expect_err("offset past end is rejected");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);

    let error = client
        .call(
            "blob-empty-request",
            method::BLOB_GET,
            &BlobGetParams {
                session: session.session.clone(),
                blob: blob.id.clone(),
                offset: 0,
                max_bytes: 0,
            },
        )
        .expect_err("zero-sized requests are rejected");
    assert_eq!(error.code, error_code::INVALID_PARAMS);

    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    client.shutdown();
}

#[test]
fn large_image_blob_streams_in_chunks() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-large-image");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-large-image",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "image-large now".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let image = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Image { .. },
                ..
            }
        )
    });
    let blob = match image.event {
        AdapterEvent::ContentDelta {
            block: ContentBlock::Image { blob, .. },
            ..
        } => blob,
        _ => unreachable!(),
    };
    assert_eq!(blob.id, "blob-gradient");
    assert_eq!(blob.display_name(), "gradient.png");

    let expected = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/gradient.png"
    ))
    .expect("fixture exists");
    let mut fetched = Vec::new();
    let mut offset = 0;
    loop {
        let result: BlobGetResult = serde_json::from_value(
            client
                .call(
                    &format!("gradient-{offset}"),
                    method::BLOB_GET,
                    &BlobGetParams {
                        session: session.session.clone(),
                        blob: blob.id.clone(),
                        offset,
                        max_bytes: 1024,
                    },
                )
                .unwrap(),
        )
        .unwrap();
        let chunk = decode_base64(&result.bytes_b64).expect("valid chunk base64");
        fetched.extend_from_slice(&chunk);
        match result.next_offset {
            Some(next) => {
                assert_eq!(next, offset + chunk.len() as u64);
                offset = next;
            }
            None => break,
        }
    }
    assert_eq!(fetched, expected);
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    client.shutdown();
}

#[test]
fn blob_get_requires_images_capability() {
    let mut client = Client::spawn("core", &[]);
    client.initialize();
    let session = create(&mut client, "create-blob-core");
    let error = client
        .call(
            "blob-core",
            method::BLOB_GET,
            &BlobGetParams {
                session: session.session,
                blob: "blob-pixel".to_owned(),
                offset: 0,
                max_bytes: 8,
            },
        )
        .expect_err("core profile has no images capability");
    assert_eq!(error.code, error_code::CAPABILITY_UNAVAILABLE);
    client.shutdown();
}

#[test]
fn blob_get_requires_the_session_to_have_declared_the_blob() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-undeclared-blob");
    let error = client
        .call(
            "blob-undeclared",
            method::BLOB_GET,
            &BlobGetParams {
                session: session.session,
                blob: "blob-pixel".to_owned(),
                offset: 0,
                max_bytes: 8,
            },
        )
        .expect_err("blob must be declared by the session first");
    assert_eq!(error.code, error_code::BUSINESS_ERROR);
    client.shutdown();
}

/// 工具产出的图片带 `call_id`，视图据此把它排进卡片；调用、结果、图片共用同一个 id
#[test]
fn tool_attached_images_carry_their_call_id() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-tool-image");
    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-tool-image",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "tool-image now".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let call = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::ToolCall { .. },
                ..
            }
        )
    });
    let call_id = match call.event {
        AdapterEvent::ContentDelta {
            block: ContentBlock::ToolCall { call_id, .. },
            ..
        } => call_id,
        _ => unreachable!(),
    };

    let image = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Image { .. },
                ..
            }
        )
    });
    let (blob, attached) = match image.event {
        AdapterEvent::ContentDelta {
            block: ContentBlock::Image { blob, call_id },
            ..
        } => (blob, call_id),
        _ => unreachable!(),
    };
    assert_eq!(attached.as_deref(), Some(call_id.as_str()));
    assert_eq!(blob.id, "blob-pixel");

    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));
    client.shutdown();
}

/// 回放与实时共用同一套内容块：图片在 attach 之后仍要重建，且它引用的 blob
/// 仍要能取回。声明过的 blob 在会话存活期内必须可读，预算只作用于能否声明。
#[test]
fn replay_rebuilds_image_blocks_with_readable_blobs() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-replay-image");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-replay-image",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "image now".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let live = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Image { .. },
                ..
            }
        )
    });
    let live_blob = match live.event {
        AdapterEvent::ContentDelta {
            block: ContentBlock::Image { blob, .. },
            ..
        } => blob,
        _ => unreachable!(),
    };
    client.wait_for_event(|event| matches!(event.event, AdapterEvent::TurnCompleted { .. }));

    let page: AttachHistory = serde_json::from_value(
        client
            .call(
                "attach-replay-image",
                method::SESSION_ATTACH,
                &SessionAttachParams {
                    session: session.session.clone(),
                    cursor: Some("0".to_owned()),
                    limit: Some(1000),
                    mcp: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();
    let replayed = page
        .events
        .iter()
        .find_map(|replay| match &replay.event {
            AdapterEvent::ContentDelta {
                block: ContentBlock::Image { blob, .. },
                ..
            } => Some(blob.clone()),
            _ => None,
        })
        .expect("replay must rebuild the image block");
    assert_eq!(replayed, live_blob, "replayed image matches the live one");

    let chunk: BlobGetResult = serde_json::from_value(
        client
            .call(
                "blob-replayed",
                method::BLOB_GET,
                &BlobGetParams {
                    session: session.session.clone(),
                    blob: replayed.id.clone(),
                    offset: 0,
                    max_bytes: 16,
                },
            )
            .unwrap(),
    )
    .unwrap();
    assert!(!chunk.bytes_b64.is_empty(), "replayed blob stays readable");
    client.shutdown();
}

/// 子代理树：声明块先到，归属块把子调用挂进父卡，父卡自己仍是一张普通工具卡
#[test]
fn subagent_blocks_carry_their_delegation() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-tree");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-tree",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "tree 探索桌面".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let event = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Subagent { .. },
                ..
            }
        )
    });
    let AdapterEvent::ContentDelta {
        block: ContentBlock::Subagent { id, parent_call_id },
        ..
    } = event.event
    else {
        panic!("expected a subagent declaration");
    };
    assert!(!id.is_empty());
    assert!(parent_call_id.is_some(), "声明要指向发起它的调用");

    let event = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::Delegated { .. },
                ..
            }
        )
    });
    let AdapterEvent::ContentDelta {
        block: ContentBlock::Delegated { delegate, block },
        ..
    } = event.event
    else {
        panic!("expected a delegated block");
    };
    assert_eq!(delegate, id);
    assert!(matches!(*block, ContentBlock::ToolCall { .. }));
    client.shutdown();
}
#[test]
fn tool_progress_frames_precede_the_result() {
    let mut client = Client::spawn("full", &[]);
    client.initialize();
    let session = create(&mut client, "create-progress");

    let _: PromptResult = serde_json::from_value(
        client
            .call(
                "prompt-progress",
                method::PROMPT,
                &PromptParams {
                    session: session.session.clone(),
                    text: "progress scan".to_owned(),
                    delivery: PromptDelivery::Steer,
                    attachments: Vec::new(),
                },
            )
            .unwrap(),
    )
    .unwrap();

    let call = client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::ToolCall { .. },
                ..
            }
        )
    });
    let AdapterEvent::ContentDelta {
        block: ContentBlock::ToolCall { call_id, .. },
        ..
    } = call.event
    else {
        panic!("expected a tool call");
    };
    let mut steps = Vec::new();
    for _ in 0..2 {
        let event = client.wait_for_event(|event| {
            matches!(
                event.event,
                AdapterEvent::ContentDelta {
                    block: ContentBlock::ToolProgress { .. },
                    ..
                }
            )
        });
        let AdapterEvent::ContentDelta {
            block:
                ContentBlock::ToolProgress {
                    call_id: progress_id,
                    text,
                },
            ..
        } = event.event
        else {
            panic!("expected a progress frame");
        };
        assert_eq!(progress_id, call_id, "过程帧挂在同一个调用上");
        steps.push(text);
    }
    assert_eq!(steps, ["扫描 1 / 3", "扫描 3 / 3"]);
    client.wait_for_event(|event| {
        matches!(
            event.event,
            AdapterEvent::ContentDelta {
                block: ContentBlock::ToolResult { .. },
                ..
            }
        )
    });
    client.shutdown();
}
