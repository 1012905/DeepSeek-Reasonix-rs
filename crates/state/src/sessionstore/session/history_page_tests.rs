use super::*;
use crate::sessionstore::final_answer::turn_work_ms;
use reasonix_contract::provider::ToolCall;

fn user(content: &str) -> Message {
    Message {
        role: Role::USER,
        content: content.to_string(),
        ..Message::default()
    }
}

fn assistant(content: &str) -> Message {
    Message {
        role: Role::ASSISTANT,
        content: content.to_string(),
        ..Message::default()
    }
}

fn call(id: &str) -> ToolCall {
    ToolCall {
        id: id.to_string(),
        name: "read_file".to_string(),
        ..ToolCall::default()
    }
}

fn tool(call_id: &str, content: &str) -> Message {
    Message {
        role: Role::TOOL,
        tool_call_id: call_id.to_string(),
        content: content.to_string(),
        ..Message::default()
    }
}

#[test]
fn a_page_keeps_its_absolute_range_and_cross_page_tool_context() {
    let s = Session::new("system");
    s.add(Message {
        created_at: 123,
        ..user("question")
    });
    s.add(Message {
        tool_calls: vec![call("call")],
        ..assistant("")
    });
    s.add(tool("call", "answer"));

    let page = s
        .read_history_page(&HistoryPageRequest {
            limit: 1,
            ..HistoryPageRequest::default()
        })
        .expect("first page");
    assert_eq!((page.start, page.end, page.total), (3, 4, 4));
    assert_eq!(page.messages.len(), 1);
    assert_eq!(page.tool_context.len(), 1);
    assert_eq!(page.tool_context[0].message_index, 2);
    assert_eq!(page.turn_started_at, 123);

    s.add(assistant("done"));
    let previous = s
        .read_history_page(&HistoryPageRequest {
            identity: page.identity.clone(),
            anchor: page.total,
            before: page.start,
            limit: 1,
        })
        .expect("previous page");
    assert_eq!((previous.start, previous.total), (2, 4));

    s.replace(vec![Message {
        content: "new binding".to_string(),
        ..user("")
    }]);
    let refused = s.read_history_page(&HistoryPageRequest {
        identity: page.identity,
        anchor: page.total,
        before: page.start,
        limit: 1,
    });
    assert_eq!(refused.err(), Some(HistoryPageError::SnapshotChanged));
}

#[test]
fn page_work_duration_matches_the_anchored_transcript() {
    let s = Session::new("");
    s.add(Message {
        created_at: 12,
        ..user("question")
    });
    s.add(Message {
        work_duration_ms: 100,
        ..assistant("first")
    });
    let first = s
        .read_history_page(&HistoryPageRequest {
            limit: 2,
            ..HistoryPageRequest::default()
        })
        .expect("opening page");

    s.add(Message {
        host_authored: true,
        ..user("host follow-up")
    });
    s.add(Message {
        work_duration_ms: 200,
        ..assistant("second")
    });

    let old = s
        .read_history_page(&HistoryPageRequest {
            identity: first.identity.clone(),
            anchor: first.total,
            before: first.total,
            limit: 2,
        })
        .expect("anchored page");
    assert_eq!(old.work_ms, vec![0, 100]);

    let latest = s
        .read_history_page(&HistoryPageRequest {
            limit: 4,
            ..HistoryPageRequest::default()
        })
        .expect("tail page");
    assert_eq!(latest.work_ms, vec![0, 100, 0, 200]);
}

#[test]
fn local_only_tool_records_never_resurrect() {
    let s = Session::new("");
    s.add(Message {
        tool_calls: vec![call("call")],
        ..assistant("")
    });
    s.add(tool("call", "visible"));
    s.add(Message {
        name: ACTION_MESSAGE_NAME.to_string(),
        local_only: true,
        ..tool("call", "local")
    });

    let page = s
        .read_history_page(&HistoryPageRequest {
            limit: 1,
            ..HistoryPageRequest::default()
        })
        .expect("tail page");
    assert!(page.tool_context.is_empty());
    assert_eq!(
        s.read_history_tool_output("call").as_deref(),
        Some("visible")
    );

    s.add(Message {
        name: ACTION_MESSAGE_NAME.to_string(),
        local_only: true,
        tool_calls: vec![call("hidden")],
        ..assistant("")
    });
    s.add(tool("hidden", "result"));
    let page = s
        .read_history_page(&HistoryPageRequest {
            limit: 1,
            ..HistoryPageRequest::default()
        })
        .expect("later tail page");
    assert!(page.tool_context.is_empty());
    assert_eq!(s.read_history_tool_output("absent"), None);
}

#[test]
fn a_cursor_keeps_its_window_while_the_log_grows() {
    let s = Session::new("system");
    s.add(user("anchor"));
    let page = s
        .read_history_page(&HistoryPageRequest {
            limit: 1,
            ..HistoryPageRequest::default()
        })
        .expect("anchored page");

    std::thread::scope(|scope| {
        for _ in 0..4 {
            let session = &s;
            scope.spawn(move || {
                for _ in 0..200 {
                    session.add(assistant("appended"));
                }
            });
        }
        for _ in 0..100 {
            let read = s
                .read_history_page(&HistoryPageRequest {
                    identity: page.identity.clone(),
                    anchor: page.total,
                    before: page.end,
                    limit: 1,
                })
                .expect("cursor read");
            assert_eq!(read.total, page.total);
            assert_eq!(read.messages[0].content, "anchor");
        }
    });
}

#[test]
fn an_out_of_range_page_is_refused_not_truncated() {
    let s = Session::new("");
    s.add(user("one"));
    s.add(assistant("two"));
    for limit in [0, -1, HISTORY_PAGE_MAX_LIMIT + 1] {
        let refused = s.read_history_page(&HistoryPageRequest {
            limit,
            ..HistoryPageRequest::default()
        });
        assert_eq!(refused.err(), Some(HistoryPageError::PageRange));
    }
    let head = s
        .read_history_page(&HistoryPageRequest {
            limit: 1,
            ..HistoryPageRequest::default()
        })
        .expect("tail page");
    for (anchor, before) in [(3, 3), (-1, 0), (2, 3)] {
        let refused = s.read_history_page(&HistoryPageRequest {
            identity: head.identity.clone(),
            anchor,
            before,
            limit: 1,
        });
        assert_eq!(refused.err(), Some(HistoryPageError::PageRange));
    }
    assert_eq!(
        s.read_history_page(&HistoryPageRequest {
            identity: "unknown-snapshot".to_string(),
            anchor: 2,
            before: 2,
            limit: 1,
        })
        .err(),
        Some(HistoryPageError::SnapshotChanged)
    );
}

#[test]
fn a_content_rewrite_rebuilds_the_index_under_a_new_identity() {
    let s = Session::new("");
    s.add(Message {
        tool_calls: vec![call("call")],
        ..assistant("")
    });
    s.add(tool("call", "first answer"));
    let page = s
        .read_history_page(&HistoryPageRequest {
            limit: 2,
            ..HistoryPageRequest::default()
        })
        .expect("initial page");

    s.rewrite(
        vec![
            Message {
                tool_calls: vec![call("call")],
                ..assistant("")
            },
            tool("call", "second answer"),
        ],
        "test rewrite",
    );

    assert_eq!(
        s.read_history_page(&HistoryPageRequest {
            identity: page.identity.clone(),
            anchor: page.total,
            before: page.total,
            limit: 2,
        })
        .err(),
        Some(HistoryPageError::SnapshotChanged)
    );
    assert_eq!(
        s.read_history_tool_output("call").as_deref(),
        Some("second answer")
    );
    let rebuilt = s
        .read_history_page(&HistoryPageRequest {
            limit: 2,
            ..HistoryPageRequest::default()
        })
        .expect("rebuilt page");
    assert_ne!(rebuilt.identity, page.identity);
    assert_eq!(rebuilt.messages[1].content, "second answer");
}

#[test]
fn the_paged_work_figures_agree_with_the_whole_transcript() {
    let s = Session::new("");
    s.add(Message {
        created_at: 12,
        ..user("question")
    });
    s.add(Message {
        work_duration_ms: 100,
        ..assistant("first")
    });
    s.add(Message {
        tool_calls: vec![call("call")],
        work_duration_ms: 900,
        ..assistant("calling")
    });
    s.add(tool("call", "output"));
    s.add(Message {
        work_duration_ms: 250,
        ..assistant("done")
    });
    s.add(Message {
        host_authored: true,
        ..user("host follow-up")
    });
    s.add(Message {
        work_duration_ms: 200,
        ..assistant("second")
    });
    let page = s
        .read_history_page(&HistoryPageRequest {
            limit: 500,
            ..HistoryPageRequest::default()
        })
        .expect("whole page");
    assert_eq!(page.work_ms, turn_work_ms(&s.snapshot()));
}
