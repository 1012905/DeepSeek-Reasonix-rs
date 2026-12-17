//! 对外 JSON：工具结果要把这些类型直接序列化给模型

use tui_model::{SessionId, TurnId};
use tui_orch::{
    ContextTree, ItemId, ItemKind, ItemNode, OrchResponse, SessionRow, SessionState, TurnNode,
    TurnStatus,
};

#[test]
fn item_ids_kinds_and_turn_status_use_the_wire_names() {
    let tree = ContextTree {
        session: SessionId::new("s-1"),
        turns: vec![TurnNode {
            turn: TurnId::new("t-1"),
            status: TurnStatus::Completed,
            started_at_ms: None,
            ended_at_ms: None,
            items: vec![ItemNode {
                id: ItemId::new("t-1:0"),
                kind: ItemKind::ToolCall,
                at_ms: None,
                preview: "x".to_owned(),
            }],
        }],
        complete: true,
        gaps: 0,
        loading: false,
    };

    let value = serde_json::to_value(&tree).expect("serialize");
    assert_eq!(value["turns"][0]["status"], "completed");
    assert_eq!(value["turns"][0]["items"][0]["id"], "t-1:0");
    assert_eq!(value["turns"][0]["items"][0]["kind"], "tool_call");
}

#[test]
fn session_rows_serialize_states_in_snake_case() {
    let row = SessionRow {
        session: SessionId::new("s-1"),
        title: "parent".to_owned(),
        cwd: None,
        state: SessionState::Running,
        last_outcome: None,
        model: None,
        agent: None,
        effort: None,
        permission: None,
        parent: None,
        children: 1,
        queued: 0,
        watchers: 1,
        updated_at_ms: 7,
    };

    let value = serde_json::to_value(&row).expect("serialize");
    assert_eq!(value["session"], "s-1");
    assert_eq!(value["state"], "running");
    assert_eq!(value["children"], 1);
}

#[test]
fn responses_use_snake_case_variant_keys() {
    let rows = OrchResponse::Sessions(Vec::new());
    assert_eq!(
        serde_json::to_value(&rows).expect("serialize"),
        serde_json::json!({ "sessions": [] })
    );

    let sent = OrchResponse::Sent {
        session: SessionId::new("s-1"),
        turn: TurnId::new("t-1"),
    };
    assert_eq!(
        serde_json::to_value(&sent).expect("serialize"),
        serde_json::json!({ "sent": { "session": "s-1", "turn": "t-1" } })
    );
}
