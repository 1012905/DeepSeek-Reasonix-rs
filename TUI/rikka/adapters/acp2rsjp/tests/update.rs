//! `session/update` 全变体分类

use acp2rsjp::acp::update::{UpdateKind, classify};
use agent_client_protocol_schema::v1::SessionUpdate;
use serde_json::{Value, json};

#[test]
fn every_variant_is_classified() {
    let cases: Vec<(Value, UpdateKind)> = vec![
        (
            json!({"sessionUpdate":"user_message_chunk","content":{"type":"text","text":"u"}}),
            UpdateKind::UserMessage,
        ),
        (
            json!({"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"a"}}),
            UpdateKind::AgentMessage,
        ),
        (
            json!({"sessionUpdate":"agent_thought_chunk","content":{"type":"text","text":"t"}}),
            UpdateKind::AgentThought,
        ),
        (
            json!({"sessionUpdate":"tool_call","toolCallId":"c1","title":"t"}),
            UpdateKind::ToolCall,
        ),
        (
            json!({"sessionUpdate":"tool_call_update","toolCallId":"c1"}),
            UpdateKind::ToolCallUpdate,
        ),
        (
            json!({"sessionUpdate":"plan","entries":[]}),
            UpdateKind::Plan,
        ),
        (
            json!({"sessionUpdate":"plan_update","plan":{"type":"items","planId":"p1","entries":[]}}),
            UpdateKind::PlanUpdate,
        ),
        (
            json!({"sessionUpdate":"plan_removed","planId":"p1"}),
            UpdateKind::PlanRemoved,
        ),
        (
            json!({"sessionUpdate":"available_commands_update","availableCommands":[]}),
            UpdateKind::AvailableCommands,
        ),
        (
            json!({"sessionUpdate":"current_mode_update","currentModeId":"code"}),
            UpdateKind::CurrentMode,
        ),
        (
            json!({"sessionUpdate":"config_option_update","configOptions":[]}),
            UpdateKind::ConfigOption,
        ),
        (
            json!({"sessionUpdate":"session_info_update","title":"x"}),
            UpdateKind::SessionInfo,
        ),
        (
            json!({"sessionUpdate":"usage_update","used":10,"size":100}),
            UpdateKind::Usage,
        ),
        (
            json!({"sessionUpdate":"notice","severity":"info","title":"x"}),
            UpdateKind::Notice,
        ),
        (
            json!({"sessionUpdate":"compaction_update","compactionId":"c1","status":"in_progress"}),
            UpdateKind::Compaction,
        ),
        (
            json!({"sessionUpdate":"compaction_summary_chunk","compactionId":"c1","content":{"type":"text","text":"s"}}),
            UpdateKind::CompactionSummary,
        ),
        (
            json!({"sessionUpdate":"subagent_update","sessionId":"s-1"}),
            UpdateKind::Subagent,
        ),
        (
            json!({"sessionUpdate":"session_message","messageId":"m1"}),
            UpdateKind::SessionMessage,
        ),
        (
            json!({"sessionUpdate":"session_message_chunk","messageId":"m1","content":{"type":"text","text":"c"}}),
            UpdateKind::SessionMessageChunk,
        ),
    ];

    for (value, expected) in cases {
        let update: SessionUpdate = serde_json::from_value(value.clone())
            .unwrap_or_else(|error| panic!("failed to parse {value}: {error}"));
        assert_eq!(classify(&update), expected, "for {value}");
    }
}

#[test]
fn unknown_variant_is_rejected_at_the_schema_layer() {
    // 未知 sessionUpdate 值以 `_` 开头是扩展点；S2 捕获解析失败后跳过，不中断连接
    let result = serde_json::from_value::<SessionUpdate>(json!({"sessionUpdate":"_future"}));
    assert!(result.is_err());
}
