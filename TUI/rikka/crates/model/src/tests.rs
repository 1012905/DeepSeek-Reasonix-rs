//! 序列化与校验的单元测试

use super::*;

#[test]
fn tool_call_key_field_is_optional_on_the_wire() {
    let block = ContentBlock::ToolCall {
        call_id: "call-1".to_owned(),
        name: "edit".to_owned(),
        arguments: "{}".to_owned(),
        key_field: None,
    };
    let value = serde_json::to_value(&block).unwrap();
    assert!(value.get("key_field").is_none());
    assert_eq!(
        serde_json::from_value::<ContentBlock>(value).unwrap(),
        block
    );

    let with_key: ContentBlock = serde_json::from_value(serde_json::json!({
        "kind": "tool_call",
        "call_id": "call-1",
        "name": "edit",
        "arguments": "{\"path\":\"a.rs\"}",
        "key_field": "path"
    }))
    .unwrap();
    assert!(matches!(
        with_key,
        ContentBlock::ToolCall {
            key_field: Some(field),
            ..
        } if field == "path"
    ));
}

#[test]
fn diff_block_keeps_optional_fields_out_of_the_wire() {
    let block = ContentBlock::Diff {
        call_id: None,
        path: "src/main.rs".to_owned(),
        patch: "@@ -1 +1 @@\n-old\n+new\n".to_owned(),
        status: DiffStatus::Added,
        additions: None,
        deletions: None,
    };
    let value = serde_json::to_value(&block).unwrap();
    assert_eq!(value["kind"], "diff");
    assert_eq!(value["status"], "added");
    assert!(value.get("call_id").is_none());
    assert!(value.get("additions").is_none());
    assert_eq!(
        serde_json::from_value::<ContentBlock>(value).unwrap(),
        block
    );

    let full: ContentBlock = serde_json::from_value(serde_json::json!({
        "kind": "diff",
        "call_id": "call-1",
        "path": "src/main.rs",
        "patch": "@@ -1 +1 @@\n-old\n+new\n",
        "status": "modified",
        "additions": 1,
        "deletions": 1
    }))
    .unwrap();
    assert!(matches!(
        full,
        ContentBlock::Diff {
            call_id: Some(ref id),
            status: DiffStatus::Modified,
            additions: Some(1),
            deletions: Some(1),
            ..
        } if id == "call-1"
    ));
}

#[test]
fn ids_are_transparent_strings() {
    let session = SessionId::new("s-1");
    assert_eq!(session.as_str(), "s-1");
    assert_eq!(serde_json::to_string(&session).unwrap(), "\"s-1\"");
}

#[test]
fn command_serializes_with_tag() {
    let command = AdapterCommand::Prompt {
        session: SessionId::new("s-1"),
        text: "hello".to_owned(),
        delivery: PromptDelivery::Steer,
        attachments: Vec::new(),
    };
    let value = serde_json::to_value(&command).unwrap();
    assert_eq!(value["kind"], "prompt");
    assert_eq!(value["delivery"], "steer");
}

#[test]
fn response_value_is_structured_json() {
    let command = AdapterCommand::RespondRequest {
        session: SessionId::new("s-1"),
        request: RequestId::new("r-1"),
        value: serde_json::json!({"decision": "allow", "remember": true}),
    };
    let value = serde_json::to_value(&command).unwrap();
    assert_eq!(value["value"]["decision"], "allow");
}

fn form_request() -> UiRequest {
    let choice = |id: &str, label: &str| UiOption {
        id: id.to_owned(),
        label: label.to_owned(),
        description: None,
        destructive: false,
    };
    UiRequest {
        id: RequestId::new("r-1"),
        kind: RequestKind::Form,
        title: "Form".to_owned(),
        body: "Fill".to_owned(),
        options: Vec::new(),
        custom: false,
        fields: vec![
            UiField {
                id: "name".to_owned(),
                label: "Name".to_owned(),
                kind: UiFieldKind::Text,
                required: true,
                default: None,
                options: Vec::new(),
                placeholder: None,
                max_len: Some(3),
                multiple: false,
                custom: false,
                description: None,
            },
            UiField {
                id: "note".to_owned(),
                label: "Note".to_owned(),
                kind: UiFieldKind::Multiline,
                required: false,
                default: None,
                options: Vec::new(),
                placeholder: None,
                max_len: None,
                multiple: false,
                custom: false,
                description: None,
            },
            UiField {
                id: "mode".to_owned(),
                label: "Mode".to_owned(),
                kind: UiFieldKind::Select,
                required: true,
                default: Some(serde_json::json!("safe")),
                options: vec![choice("safe", "safe"), choice("fast", "fast")],
                placeholder: None,
                max_len: None,
                multiple: false,
                custom: false,
                description: None,
            },
            UiField {
                id: "confirm".to_owned(),
                label: "Confirm".to_owned(),
                kind: UiFieldKind::Bool,
                required: true,
                default: Some(serde_json::json!(false)),
                options: Vec::new(),
                placeholder: None,
                max_len: None,
                multiple: false,
                custom: false,
                description: None,
            },
            UiField {
                id: "langs".to_owned(),
                label: "Langs".to_owned(),
                kind: UiFieldKind::Select,
                required: false,
                default: None,
                options: vec![choice("rust", "rust"), choice("go", "go")],
                placeholder: None,
                max_len: None,
                multiple: true,
                custom: true,
                description: None,
            },
            UiField {
                id: "flavor".to_owned(),
                label: "Flavor".to_owned(),
                kind: UiFieldKind::Select,
                required: false,
                default: None,
                options: vec![choice("mild", "mild"), choice("spicy", "spicy")],
                placeholder: None,
                max_len: None,
                multiple: false,
                custom: true,
                description: None,
            },
        ],
        expires_at_ms: None,
    }
}

#[test]
fn form_answers_follow_field_kinds() {
    let request = form_request();
    assert_eq!(
        request.validate_value(&serde_json::json!({
            "name": "ab", "mode": "safe", "confirm": false
        })),
        Ok(())
    );
    assert_eq!(
        request.validate_value(&serde_json::json!([])),
        Err(UiValueError::NotAnObject)
    );
    assert_eq!(
        request.validate_value(&serde_json::json!({"mode": "safe", "confirm": true})),
        Err(UiValueError::MissingField("name".to_owned()))
    );
    assert_eq!(
        request.validate_value(&serde_json::json!({
            "name": "", "mode": "safe", "confirm": true
        })),
        Err(UiValueError::MissingField("name".to_owned()))
    );
    assert_eq!(
        request.validate_value(&serde_json::json!({
            "name": "abcd", "mode": "safe", "confirm": true
        })),
        Err(UiValueError::InvalidField("name".to_owned()))
    );
    assert_eq!(
        request.validate_value(&serde_json::json!({
            "name": "ab", "mode": "safe", "confirm": "true"
        })),
        Err(UiValueError::InvalidField("confirm".to_owned()))
    );
    assert_eq!(
        request.validate_value(&serde_json::json!({
            "name": "ab", "mode": "other", "confirm": true
        })),
        Err(UiValueError::InvalidField("mode".to_owned()))
    );
    assert_eq!(
        request.validate_value(&serde_json::json!({
            "name": "ab", "mode": "safe", "confirm": true, "extra": 1
        })),
        Err(UiValueError::UnknownField("extra".to_owned()))
    );
    let mut approval = form_request();
    approval.kind = RequestKind::Approval;
    assert_eq!(
        approval.validate_value(&serde_json::json!({"decision": "allow"})),
        Ok(()),
        "other kinds stay adapter-defined"
    );
}

#[test]
fn select_answers_follow_multiple_and_custom() {
    let field = |multiple: bool, custom: bool| UiField {
        id: "pick".to_owned(),
        label: "Pick".to_owned(),
        kind: UiFieldKind::Select,
        required: false,
        default: None,
        options: ["a", "b"]
            .into_iter()
            .map(|id| UiOption {
                id: id.to_owned(),
                label: id.to_owned(),
                description: None,
                destructive: false,
            })
            .collect(),
        placeholder: None,
        max_len: None,
        multiple,
        custom,
        description: None,
    };
    let plain = field(false, false);
    assert!(plain.accepts(&serde_json::json!("a")));
    assert!(!plain.accepts(&serde_json::json!("c")));
    assert!(
        plain.accepts(&serde_json::json!("")),
        "空串是没答，不是类型错"
    );
    assert!(!plain.accepts(&serde_json::json!(["a"])));

    let open = field(false, true);
    assert!(open.accepts(&serde_json::json!("a")));
    assert!(open.accepts(&serde_json::json!("自己写的")));
    assert!(!open.accepts(&serde_json::json!("   ")));

    let multi = field(true, false);
    assert!(multi.accepts(&serde_json::json!(["a", "b"])));
    assert!(multi.accepts(&serde_json::json!([])));
    assert!(!multi.accepts(&serde_json::json!("a")));
    assert!(!multi.accepts(&serde_json::json!(["c"])));
    assert!(!multi.accepts(&serde_json::json!([""])));

    let multi_open = field(true, true);
    assert!(multi_open.accepts(&serde_json::json!(["a", "自己写的"])));
    assert!(multi_open.accepts(&serde_json::json!(["自己写的"])));
}

#[test]
fn a_required_multiple_choice_rejects_empty_answers() {
    let mut request = form_request();
    request.fields.retain(|field| field.id == "langs");
    request.fields[0].required = true;
    let answer =
        |langs: serde_json::Value| request.validate_value(&serde_json::json!({ "langs": langs }));
    assert_eq!(
        answer(serde_json::json!([])),
        Err(UiValueError::MissingField("langs".to_owned()))
    );
    assert_eq!(
        answer(serde_json::json!("")),
        Err(UiValueError::MissingField("langs".to_owned()))
    );
    assert_eq!(answer(serde_json::json!(["rust"])), Ok(()));
}

#[test]
fn field_defaults_keep_their_json_type() {
    let request = form_request();
    let value = serde_json::to_value(&request).unwrap();
    assert_eq!(value["fields"][2]["default"], serde_json::json!("safe"));
    assert_eq!(value["fields"][3]["default"], serde_json::json!(false));
}

#[test]
fn new_session_events_are_routable() {
    let user = AdapterEvent::UserMessage {
        session: SessionId::new("s-1"),
        turn: TurnId::new("t-1"),
        text: "hello".to_owned(),
        delivery: PromptDelivery::Steer,
        attachments: Vec::new(),
        skills: Vec::new(),
    };
    assert_eq!(user.session_id().map(SessionId::as_str), Some("s-1"));
    let resolved = AdapterEvent::RequestResolved {
        session: SessionId::new("s-1"),
        request: RequestId::new("r-1"),
        value: serde_json::json!({"allow": true}),
    };
    assert_eq!(resolved.session_id().map(SessionId::as_str), Some("s-1"));
    assert!(EventNotification::session(Seq(1), user).validate().is_ok());
    assert!(EventNotification::global(resolved).validate().is_err());
}

#[test]
fn attach_command_carries_cursor_and_limit() {
    let command = AdapterCommand::AttachSession {
        session: SessionId::new("s-1"),
        cursor: Some("42".to_owned()),
        limit: Some(200),
        mcp: Vec::new(),
    };
    let value = serde_json::to_value(&command).unwrap();
    assert_eq!(value["cursor"], "42");
    assert_eq!(value["limit"], 200);
}

#[test]
fn model_metadata_is_optional_on_the_wire() {
    let model = ModelSpec {
        id: "m-1".to_owned(),
        label: "M1".to_owned(),
        provider: None,
        description: None,
        is_default: true,
        efforts: Vec::new(),
        context_window: None,
        max_output_tokens: None,
        input: Vec::new(),
    };
    let value = serde_json::to_value(&model).unwrap();
    assert!(value.get("context_window").is_none());
    assert!(value.get("max_output_tokens").is_none());
    assert!(value.get("input").is_none());

    let full = ModelSpec {
        context_window: Some(128_000),
        max_output_tokens: Some(8_192),
        input: vec!["text".to_owned(), "image".to_owned()],
        ..model
    };
    let value = serde_json::to_value(&full).unwrap();
    assert_eq!(value["context_window"], 128_000);
    assert_eq!(value["input"][1], "image");
    assert_eq!(serde_json::from_value::<ModelSpec>(value).unwrap(), full);
}

#[test]
fn session_scoped_events_are_routable() {
    let event = AdapterEvent::RequestCancelled {
        session: SessionId::new("s-1"),
        request: RequestId::new("r-1"),
        reason: RequestCancelReason::Timeout,
    };
    assert_eq!(event.session_id().map(SessionId::as_str), Some("s-1"));

    let global = AdapterEvent::CapabilitiesChanged {
        capabilities: CapabilitySet::new(),
    };
    assert!(global.session_id().is_none());
}

#[test]
fn lifecycle_events_are_global_and_capability_gated() {
    let suspend = AdapterEvent::Suspend {
        id: "handover-1".to_owned(),
        title: Some("Studio".to_owned()),
        text: "正在切换连接…".to_owned(),
    };
    assert!(suspend.session_id().is_none());
    assert_eq!(
        suspend.required_capability(),
        Some(caps::INTERACTION_SUSPEND)
    );
    let value = serde_json::to_value(&suspend).unwrap();
    assert_eq!(value["kind"], "suspend");
    assert_eq!(value["id"], "handover-1");
    assert_eq!(value["title"], "Studio");
    assert_eq!(
        serde_json::from_value::<AdapterEvent>(value).unwrap(),
        suspend
    );

    let resume = AdapterEvent::Resume {
        id: "handover-1".to_owned(),
    };
    assert!(resume.session_id().is_none());
    assert_eq!(
        resume.required_capability(),
        Some(caps::INTERACTION_SUSPEND)
    );

    let exit = AdapterEvent::ExitRequest {
        id: "exit-1".to_owned(),
        title: None,
        text: "请退出".to_owned(),
    };
    assert!(exit.session_id().is_none());
    assert_eq!(exit.required_capability(), Some(caps::INTERACTION_EXIT));
    assert!(EventNotification::global(exit).validate().is_ok());
}

fn provider_name(model: &str) -> Option<&'static str> {
    resolve_provider(model).map(|provider| provider.name)
}

#[test]
fn provider_matches_major_families() {
    assert_eq!(provider_name("gpt-4o"), Some("OpenAI"));
    assert_eq!(provider_name("o3-mini"), Some("OpenAI"));
    assert_eq!(provider_name("davinci-002"), Some("OpenAI"));
    assert_eq!(provider_name("claude-sonnet-4-5"), Some("Anthropic"));
    assert_eq!(provider_name("gemini-2.5-pro"), Some("Gemini"));
    assert_eq!(provider_name("grok-3"), Some("xAI"));
    assert_eq!(provider_name("deepseek-r1"), Some("DeepSeek"));
    assert_eq!(provider_name("qwen-max"), Some("Qwen"));
    assert_eq!(provider_name("qwq-32b"), Some("Qwen"));
    assert_eq!(provider_name("kimi-k2"), Some("Moonshot"));
    assert_eq!(provider_name("moonshot-v1-8k"), Some("Moonshot"));
    assert_eq!(provider_name("hailuo-02"), Some("MiniMax"));
    assert_eq!(provider_name("doubao-seed-1-6"), Some("Doubao"));
    assert_eq!(provider_name("ernie-4.5"), Some("Baidu"));
    assert_eq!(provider_name("hunyuan-t1"), Some("Tencent"));
    assert_eq!(provider_name("llama-3.1-8b"), Some("Meta"));
    assert_eq!(provider_name("flux.1-dev"), Some("Black Forest Labs"));
    assert_eq!(provider_name("kling-v2"), Some("Kling"));
}

#[test]
fn provider_matches_pattern_boundaries() {
    // o1/o3/o4 只在边界处命中，词中段不误伤
    assert_eq!(provider_name("o3"), Some("OpenAI"));
    assert_eq!(provider_name("repo3"), None);
    // glm 前面是字母时不命中，边界或分隔符命中
    assert_eq!(provider_name("glm-4.6"), Some("Zhipu"));
    assert_eq!(provider_name("chatglm3-6b"), Some("Zhipu"));
    assert_eq!(provider_name("yi-lightning"), Some("Yi"));
    assert_eq!(provider_name("phi-4"), Some("Microsoft"));
    assert_eq!(provider_name("command"), Some("Cohere"));
    assert_eq!(provider_name("t2v-01"), Some("MiniMax"));
    assert_eq!(provider_name("wanx2"), Some("Wan"));
    assert_eq!(provider_name("text-embedding-v3"), Some("Qwen"));
}

#[test]
fn provider_fallbacks_catch_only_leftovers() {
    // glm-4-flash 的主 pattern 直接命中
    assert_eq!(provider_name("glm-4-flash"), Some("Zhipu"));
    // glm 前面粘了字母、主 pattern 够不着时，靠兜底关键词命中
    assert_eq!(provider_name("xglm-9b"), Some("Zhipu"));
    // 主表先胜出：step- 归 StepFun 而不是被 OpenAI 的 tts- 兜底拉走
    assert_eq!(provider_name("step-tts-mini"), Some("StepFun"));
    // OpenAI 兜底：dall-e（无短横）主关键词够不着，兜底拉回
    assert_eq!(provider_name("dall-e3"), Some("OpenAI"));
    // text-embedding-3-small 主关键词直接命中，不需要兑底
    assert_eq!(provider_name("text-embedding-3-small"), Some("OpenAI"));
    assert_eq!(provider_name("spark-max"), Some("iFlytek"));
}

#[test]
fn provider_carries_metadata_and_rejects_unknowns() {
    let claude = resolve_provider("claude-3-5-haiku").unwrap();
    assert_eq!(claude.icon, "Claude.Color");
    assert_eq!(claude.label, Some("Claude"));

    let deepseek = resolve_provider(" DeepSeek-R1 ").unwrap();
    assert_eq!(deepseek.icon, "DeepSeek.Color");
    assert_eq!(deepseek.name, "DeepSeek");

    assert_eq!(provider_name(""), None);
    assert_eq!(provider_name("   "), None);
    assert_eq!(provider_name("totally-unknown-model"), None);
}

#[test]
fn status_usage_mode_round_trips_on_the_wire() {
    for (mode, wire) in [
        (UsageMode::Reported, "reported"),
        (UsageMode::Accumulate, "accumulate"),
        (UsageMode::Estimate, "estimate"),
    ] {
        let event = AdapterEvent::StatusUsage {
            session: SessionId::new("s-1"),
            mode,
            usage: None,
        };
        let value = serde_json::to_value(&event).unwrap();
        assert_eq!(value["kind"], "status_usage");
        assert_eq!(value["mode"], wire);
        assert!(value.get("usage").is_none());
        assert_eq!(
            serde_json::from_value::<AdapterEvent>(value).unwrap(),
            event
        );
    }

    let reported = AdapterEvent::StatusUsage {
        session: SessionId::new("s-1"),
        mode: UsageMode::Reported,
        usage: Some(Usage {
            input_tokens: 120,
            cache_hit_tokens: Some(80),
            cache_miss_tokens: Some(40),
            output_tokens: 12,
            cost_usd: None,
        }),
    };
    let value = serde_json::to_value(&reported).unwrap();
    assert_eq!(value["usage"]["input_tokens"], 120);
    assert_eq!(value["usage"]["cache_hit_tokens"], 80);
    assert_eq!(
        serde_json::from_value::<AdapterEvent>(value).unwrap(),
        reported
    );
}
