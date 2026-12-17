//! 请求夹具

use super::prelude::*;
use super::shell::apply;

pub(crate) fn approval_request() -> UiRequest {
    UiRequest {
        id: RequestId::new("r-1"),
        kind: RequestKind::Approval,
        title: "运行 cargo test？".to_owned(),
        body: "只读检查".to_owned(),
        options: vec![
            UiOption {
                id: "allow".to_owned(),
                label: "允许".to_owned(),
                description: None,
                destructive: false,
            },
            UiOption {
                id: "deny".to_owned(),
                label: "拒绝".to_owned(),
                description: None,
                destructive: true,
            },
        ],
        custom: true,
        fields: Vec::new(),
        expires_at_ms: None,
    }
}

/// 单字段表单：面板走字段态而不是选项态
pub(crate) fn form_request() -> UiRequest {
    UiRequest {
        id: RequestId::new("f-1"),
        kind: RequestKind::Form,
        title: "补全信息".to_owned(),
        body: String::new(),
        options: Vec::new(),
        custom: false,
        fields: vec![UiField {
            id: "name".to_owned(),
            label: "名称".to_owned(),
            kind: UiFieldKind::Text,
            required: true,
            default: None,
            options: Vec::new(),
            placeholder: None,
            max_len: None,
            multiple: false,
            custom: false,
            description: None,
        }],
        expires_at_ms: None,
    }
}

pub(crate) fn open_request(shell: &mut Shell, session: &SessionId, request: UiRequest) {
    let mut seq = 500;
    apply(
        shell,
        &mut seq,
        AdapterEvent::Request {
            session: session.clone(),
            request,
        },
    );
}

/// 表单请求骨架：标题与说明固定，字段由用例给
pub(crate) fn simple_form(fields: Vec<UiField>) -> UiRequest {
    UiRequest {
        id: RequestId::new("f-1"),
        kind: RequestKind::Form,
        title: "补全信息".to_owned(),
        body: "说明".to_owned(),
        options: Vec::new(),
        custom: false,
        fields,
        expires_at_ms: None,
    }
}

pub(crate) fn text_field(id: &str, label: &str, value: &str) -> UiField {
    UiField {
        id: id.to_owned(),
        label: label.to_owned(),
        kind: UiFieldKind::Text,
        required: true,
        default: Some(serde_json::json!(value)),
        options: Vec::new(),
        placeholder: None,
        max_len: None,
        multiple: false,
        custom: false,
        description: None,
    }
}

pub(crate) fn multiline_field(id: &str, label: &str, value: &str) -> UiField {
    UiField {
        id: id.to_owned(),
        label: label.to_owned(),
        kind: UiFieldKind::Multiline,
        required: false,
        default: Some(serde_json::json!(value)),
        options: Vec::new(),
        placeholder: None,
        max_len: None,
        multiple: false,
        custom: false,
        description: None,
    }
}
