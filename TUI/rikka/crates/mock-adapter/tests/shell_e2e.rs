//! Process-level L4 wiring: real mock adapter, adapter runtime, shell reducer.

use std::thread;
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tui_adapter::{AdapterHandle, AdapterOptions, AdapterSpec, start};
use tui_model::{BlobPutAck, BlobRef, PromptDelivery, SessionId, SessionStatus};
use tui_shell::Action;
use tui_shell::{Retention, Shell, ShellChange, TurnStatus};

// 并行测试/调试构建下事件泵可能被媒体与 PTY 测试抢占；等待只影响测试
const WAIT: Duration = Duration::from_secs(10);

struct Driver {
    handle: AdapterHandle,
    shell: Shell,
    errors: Vec<String>,
    blob_puts: Vec<BlobPutAck>,
}

impl Driver {
    fn spawn(argv: &[&str]) -> Self {
        let mut args = vec!["--serve".to_owned()];
        args.extend(argv.iter().map(|value| (*value).to_owned()));
        let handle = start(
            &AdapterSpec::new(env!("CARGO_BIN_EXE_mock-adapter")).with_args(args),
            AdapterOptions {
                handshake_timeout: Duration::from_secs(2),
                command_timeout: Duration::from_secs(3),
                attach_timeout: Duration::from_secs(5),
                ..AdapterOptions::default()
            },
        )
        .expect("adapter handshake");
        let shell = Shell::new(handle.info.clone(), handle.capabilities.clone());
        Self {
            handle,
            shell,
            errors: Vec::new(),
            blob_puts: Vec::new(),
        }
    }

    fn send(&mut self, request: tui_model::AdapterRequest) {
        let _ = self.handle.commands.send(request);
    }

    fn apply_change(&mut self, change: ShellChange) {
        if let Some(ack) = change.blob_put {
            self.blob_puts.push(ack);
        }
        for request in change.commands {
            self.send(request);
        }
        if let Some(error) = change.last_error {
            self.errors.push(error.to_string());
        }
    }

    fn pump_until(&mut self, deadline: Duration, mut done: impl FnMut(&Shell) -> bool) -> bool {
        let deadline = Instant::now() + deadline;
        loop {
            self.handle.expire(Instant::now());
            while let Ok(notification) = self.handle.events.try_recv() {
                let session = notification.event.session_id().cloned();
                let change = self.shell.apply_event(notification);
                self.apply_change(change);
                if let Some(session) = session {
                    self.handle.ack(&session);
                }
            }
            while let Ok(reply) = self.handle.replies.try_recv() {
                let change = self.shell.apply_reply(reply);
                self.apply_change(change);
            }
            if done(&self.shell) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// 与 `pump_until` 同一条泵，但等的是上传应答
    fn pump_until_acked(&mut self, deadline: Duration, blob: &str) -> bool {
        let deadline = Instant::now() + deadline;
        loop {
            self.handle.expire(Instant::now());
            while let Ok(notification) = self.handle.events.try_recv() {
                let session = notification.event.session_id().cloned();
                let change = self.shell.apply_event(notification);
                self.apply_change(change);
                if let Some(session) = session {
                    self.handle.ack(&session);
                }
            }
            while let Ok(reply) = self.handle.replies.try_recv() {
                let change = self.shell.apply_reply(reply);
                self.apply_change(change);
            }
            if self
                .blob_puts
                .iter()
                .any(|ack| ack.blob == blob && ack.next_offset.is_none())
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    fn shutdown(mut self) {
        self.handle.request_shutdown();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            while let Ok(notification) = self.handle.events.try_recv() {
                let _ = self.shell.apply_event(notification);
            }
            if self.shell.state.adapter_exited.is_some() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        self.handle.kill();
    }

    fn session(&self) -> Option<SessionId> {
        self.shell
            .state
            .sessions
            .iter()
            .next()
            .map(|entry| entry.meta.id.clone())
    }
}

fn project_text(shell: &Shell, session: &SessionId) -> String {
    let Some(projection) = shell
        .state
        .sessions
        .get(session)
        .and_then(|entry| entry.projection.as_ref())
    else {
        return String::new();
    };
    projection
        .turns
        .iter()
        .flat_map(|turn| turn.items.iter())
        .filter_map(|item| match item {
            tui_shell::TranscriptItem::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn handshake_list_create_attach_and_prompt() {
    let mut driver = Driver::spawn(&[]);
    let list = driver.shell.list_sessions().expect("list");
    driver.send(list);
    assert!(driver.pump_until(WAIT, |shell| { shell.state.sessions.is_empty() }));

    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| shell.state.sessions.iter().next().is_some()));
    let session = driver.session().expect("session");

    let commands = driver.shell.attach(&session).expect("attach");
    for command in commands {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell.state.sessions.get(&session).is_some_and(|entry| {
            entry.retention == Retention::Full
                && entry.last_seq.0 >= 1
                && entry.projection.is_some()
        })
    }));

    let prompt = driver
        .shell
        .prompt(
            &session,
            "hello".to_owned(),
            PromptDelivery::Steer,
            Vec::new(),
        )
        .expect("prompt");
    driver.send(prompt);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.meta.status == SessionStatus::Idle)
            && project_text(shell, &session) == "hello"
    }));
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

/// 技能触发走线协议：先拿目录，再把技能名附在回合上；正文为空也能起回合
#[test]
fn skill_invoke_round_trips_through_the_runtime() {
    let mut driver = Driver::spawn(&[]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| shell.state.sessions.iter().next().is_some()));
    let session = driver.session().expect("session");
    for request in driver.shell.attach(&session).expect("attach") {
        driver.send(request);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some())
    }));

    let skills = driver
        .shell
        .ensure_skills(&session)
        .expect("skills")
        .expect("catalog request");
    driver.send(skills);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| !entry.skills.is_empty())
    }));

    let invoke = driver
        .shell
        .skill_invoke(
            &session,
            "mock-review".to_owned(),
            "看看这次改动".to_owned(),
            PromptDelivery::Steer,
        )
        .expect("skill.invoke");
    driver.send(invoke);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.meta.status == SessionStatus::Idle)
            && project_text(shell, &session).contains("看看这次改动")
    }));
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

#[test]
fn approval_response_resolves_the_request() {
    let mut driver = Driver::spawn(&[]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| !shell.state.sessions.is_empty()));
    let session = driver.session().expect("session");
    for command in driver.shell.attach(&session).expect("attach") {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some())
    }));
    let prompt = driver
        .shell
        .prompt(
            &session,
            "approve".to_owned(),
            PromptDelivery::Steer,
            Vec::new(),
        )
        .expect("prompt");
    driver.send(prompt);
    assert!(driver.pump_until(WAIT, |shell| {
        shell.state.sessions.get(&session).is_some_and(|entry| {
            entry
                .pending_requests
                .contains_key(&tui_model::RequestId::new("r-1"))
        })
    }));

    let response = driver
        .shell
        .respond(
            &session,
            &tui_model::RequestId::new("r-1"),
            serde_json::json!({"decision": "allow"}),
        )
        .expect("respond");
    driver.send(response);
    assert!(driver.pump_until(WAIT, |shell| {
        shell.state.sessions.get(&session).is_some_and(|entry| {
            entry.pending_requests.is_empty() && entry.meta.status == SessionStatus::Idle
        })
    }));
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

#[test]
fn slow_stream_drains_through_flow_control() {
    let mut driver = Driver::spawn(&["--inflight-limit", "4", "--chunk-delay-ms", "1"]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| !shell.state.sessions.is_empty()));
    let session = driver.session().expect("session");
    for command in driver.shell.attach(&session).expect("attach") {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some())
    }));
    let prompt = driver
        .shell
        .prompt(
            &session,
            "slow".to_owned(),
            PromptDelivery::Steer,
            Vec::new(),
        )
        .expect("prompt");
    driver.send(prompt);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.meta.status == SessionStatus::Idle)
            && project_text(shell, &session).contains("#19")
    }));
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

#[test]
fn capability_change_keeps_sessions_and_hides_tools() {
    let mut driver = Driver::spawn(&[]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| !shell.state.sessions.is_empty()));
    let session = driver.session().expect("session");
    for command in driver.shell.attach(&session).expect("attach") {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some())
    }));
    let invoke = driver
        .shell
        .invoke(
            &session,
            "mock.set-profile".to_owned(),
            vec!["core".to_owned()],
        )
        .expect("invoke");
    driver.send(invoke);
    assert!(driver.pump_until(WAIT, |shell| {
        shell.state.resolved.declared().len() == 7
            && shell.state.sessions.get(&session).is_some()
            && !tui_shell::action_available(&shell.state.resolved, &Action::OpenModel)
    }));
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

#[test]
fn crash_and_bad_frame_are_reported_without_hanging() {
    let mut driver = Driver::spawn(&["--fault", "crash-after-init"]);
    assert!(driver.pump_until(WAIT, |shell| shell.state.adapter_exited.is_some()));
    assert_eq!(driver.shell.state.adapter_exited, Some(Some(3)));
    drop(driver);

    let mut driver = Driver::spawn(&["--fault", "bad-frame"]);
    assert!(driver.pump_until(WAIT, |shell| {
        shell.state.last_error.is_some() && shell.state.adapter_exited.is_some()
    }));
    assert!(
        driver
            .shell
            .state
            .last_error
            .as_ref()
            .is_some_and(|error| error.message.contains("invalid adapter frame"))
    );
    drop(driver);
}

#[test]
fn major_mismatch_is_rejected_before_running() {
    let error = start(
        &AdapterSpec::new(env!("CARGO_BIN_EXE_mock-adapter")).with_args([
            "--serve",
            "--fault",
            "major-mismatch",
        ]),
        AdapterOptions {
            handshake_timeout: Duration::from_secs(2),
            ..AdapterOptions::default()
        },
    )
    .err()
    .expect("major mismatch");
    assert!(
        error.to_string().contains("incompatible protocol"),
        "{error}"
    );
}

#[test]
fn l5_admin_and_session_events_round_trip_through_the_runtime() {
    let mut driver = Driver::spawn(&[]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| !shell.state.sessions.is_empty()));
    let session = driver.session().expect("session");
    for command in driver.shell.attach(&session).expect("attach") {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some() && !entry.status_fields.is_empty())
    }));

    let commands = driver
        .shell
        .ensure_commands(&session)
        .expect("commands")
        .expect("catalog request");
    driver.send(commands);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| !entry.commands.is_empty())
    }));

    // 目录里的命令真的执行：效果是快照事件，正文里不留这条命令
    let invoke = driver
        .shell
        .invoke(&session, "mock.todo".to_owned(), vec!["done".to_owned()])
        .expect("command.invoke");
    driver.send(invoke);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.todos.len() == 3)
    }));

    let files = driver
        .shell
        .complete_files(&session, "src".to_owned(), Some(5))
        .expect("files");
    driver.send(files);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.completions.len() == 2)
    }));

    let rename = driver
        .shell
        .rename(&session, "renamed".to_owned())
        .expect("rename");
    driver.send(rename);
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.meta.title == "renamed")
    }));

    let delete = driver.shell.delete(&session).expect("delete");
    driver.send(delete);
    assert!(driver.pump_until(WAIT, |shell| shell.state.sessions.is_empty()));
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

#[test]
fn turn_replay_keeps_user_messages() {
    let mut driver = Driver::spawn(&[]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| !shell.state.sessions.is_empty()));
    let session = driver.session().expect("session");
    for command in driver.shell.attach(&session).expect("attach") {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some())
    }));
    let prompt = driver
        .shell
        .prompt(
            &session,
            "tool hello".to_owned(),
            PromptDelivery::Steer,
            Vec::new(),
        )
        .expect("prompt");
    driver.send(prompt);
    assert!(driver.pump_until(WAIT, |shell| {
        shell.state.sessions.get(&session).is_some_and(|entry| {
            entry.meta.status == SessionStatus::Idle
                && entry.projection.as_ref().is_some_and(|projection| {
                    projection
                        .turns
                        .iter()
                        .any(|turn| turn.status == TurnStatus::Completed)
                })
        })
    }));
    let projection = driver
        .shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .expect("projection");
    assert!(matches!(
        projection.turns[0].items.first(),
        Some(tui_shell::TranscriptItem::User { text, .. }) if text == "tool hello"
    ));
    assert_eq!(projection.turns[0].status, TurnStatus::Completed);
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

/// 压缩全程走真实进程：前端发 `session.compact`，适配器用两帧事件把条目补齐
#[test]
fn compact_settles_the_transcript_entry() {
    let mut driver = Driver::spawn(&[]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| shell.state.sessions.iter().next().is_some()));
    let session = driver.session().expect("session");
    for command in driver.shell.attach(&session).expect("attach") {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some())
    }));

    let compact = driver
        .shell
        .compact(&session, PromptDelivery::Steer)
        .expect("compact");
    driver.send(compact);
    let settled = |shell: &Shell| {
        shell
            .state
            .sessions
            .get(&session)
            .and_then(|entry| entry.projection.as_ref())
            .is_some_and(|projection| {
                projection
                    .turns
                    .iter()
                    .flat_map(|turn| turn.items.iter())
                    .any(|item| {
                        matches!(
                            item,
                            tui_shell::TranscriptItem::Compaction { compaction }
                                if compaction.summary.is_some()
                                    && compaction.tokens_after.is_some()
                        )
                    })
            })
    };
    assert!(driver.pump_until(WAIT, settled), "压缩条目没有落定");

    // 第二次压缩是新的一次，必须另起条目而不是并进上一段
    let again = driver
        .shell
        .compact(&session, PromptDelivery::Steer)
        .expect("compact again");
    driver.send(again);
    let entries = |shell: &Shell| {
        shell
            .state
            .sessions
            .get(&session)
            .and_then(|entry| entry.projection.as_ref())
            .map(|projection| {
                projection
                    .turns
                    .iter()
                    .flat_map(|turn| turn.items.iter())
                    .filter(|item| matches!(item, tui_shell::TranscriptItem::Compaction { .. }))
                    .count()
            })
            .unwrap_or(0)
    };
    assert!(driver.pump_until(WAIT, |shell| entries(shell) == 2));
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}

/// 附件先经 `blob.put` 收齐再随 `prompt` 上行，`image-input` 脚本把附件回显成图片块
#[test]
fn an_uploaded_attachment_round_trips_through_the_runtime() {
    let mut driver = Driver::spawn(&[]);
    let create = driver
        .shell
        .create_session(None, None, None, None)
        .expect("create");
    driver.send(create);
    assert!(driver.pump_until(WAIT, |shell| shell.state.sessions.iter().next().is_some()));
    let session = driver.session().expect("session");
    for command in driver.shell.attach(&session).expect("attach") {
        driver.send(command);
    }
    assert!(driver.pump_until(WAIT, |shell| {
        shell
            .state
            .sessions
            .get(&session)
            .is_some_and(|entry| entry.projection.is_some())
    }));

    let bytes = include_bytes!("../fixtures/pixel.png");
    let digest = Sha256::digest(bytes);
    let sha256 = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let blob = BlobRef {
        id: format!("up-{}", &sha256[..16]),
        mime: "image/png".to_owned(),
        size: bytes.len() as u64,
        sha256,
        name: None,
    };
    let put = driver
        .shell
        .put_blob(&session, blob.clone(), 0, bytes.to_vec())
        .expect("put blob");
    driver.send(put);
    assert!(
        driver.pump_until_acked(WAIT, &blob.id),
        "upload did not complete"
    );

    let prompt = driver
        .shell
        .prompt(
            &session,
            "image-input".to_owned(),
            PromptDelivery::Steer,
            vec![blob.clone()],
        )
        .expect("prompt with attachment");
    driver.send(prompt);
    let echoed = |shell: &Shell| {
        shell.state.sessions.get(&session).is_some_and(|entry| {
            entry.meta.status == SessionStatus::Idle
                && project_text(shell, &session).contains("image-input")
        })
    };
    assert!(driver.pump_until(WAIT, echoed), "turn did not settle");

    let projection = driver
        .shell
        .state
        .sessions
        .get(&session)
        .and_then(|entry| entry.projection.as_ref())
        .expect("projection");
    assert!(
        projection
            .turns
            .iter()
            .flat_map(|turn| turn.items.iter())
            .any(|item| matches!(
                item,
                tui_shell::TranscriptItem::Image { blob: image } if image.id == blob.id
            )),
        "the script must echo the uploaded attachment"
    );
    assert!(driver.errors.is_empty(), "{:?}", driver.errors);
    driver.shutdown();
}
