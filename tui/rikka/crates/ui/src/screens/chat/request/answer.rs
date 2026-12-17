//! 取值、校验与应答：提交发 `Respond`，Esc 发 `Dismiss`

use serde_json::{Map, Value, json};
use tui_model::{RequestKind, SessionId, UiRequest, UiValueError};

use super::RequestPanel;
use crate::Outcome;
use crate::UiAction;
use crate::i18n::{t, tf};

/// 按当前页状态拼出完整应答值
pub(crate) fn value(panel: &RequestPanel, request: &UiRequest) -> Value {
    if request.kind == RequestKind::Form {
        let mut map = Map::new();
        for (index, page) in panel.pages.iter().enumerate() {
            let Some(field_index) = page.field else {
                continue;
            };
            let Some(field) = request.fields.get(field_index) else {
                continue;
            };
            map.insert(field.id.clone(), panel.page_value(index, page));
        }
        return Value::Object(map);
    }
    let page = &panel.pages[0];
    let selected = panel.cursors[0].selected();
    let custom = panel.editors[0].text();
    match (page.options.get(selected), custom.is_empty()) {
        (Some(option), true) => json!(option.id),
        (Some(option), false) => json!({ "option": option.id, "feedback": custom }),
        (None, true) => Value::Null,
        (None, false) => json!(custom),
    }
}

/// 提交：校验失败弹错误 toast 并跳到第一页未答/非法，成功即收起面板
pub(crate) fn submit(
    panel: &mut RequestPanel,
    session: &SessionId,
    request: &UiRequest,
    outcome: &mut Outcome,
) -> bool {
    let value = value(panel, request);
    match request.validate_value(&value) {
        Ok(()) => {
            outcome.actions.push(UiAction::Respond {
                session: session.clone(),
                request: request.id.clone(),
                value,
            });
            true
        }
        Err(error) => {
            let target = error_page(panel, request, &error);
            panel.active = target;
            panel.finish_page_switch();
            outcome.reject(t("overlay.required").to_owned());
            false
        }
    }
}

/// 放弃：不校验、不带值；拒绝或取消由适配器决定
pub(crate) fn dismiss(session: &SessionId, request: &UiRequest, outcome: &mut Outcome) -> bool {
    outcome.actions.push(UiAction::Dismiss {
        session: session.clone(),
        request: request.id.clone(),
    });
    true
}

fn error_page(panel: &RequestPanel, request: &UiRequest, error: &UiValueError) -> usize {
    let id = match error {
        UiValueError::MissingField(id) | UiValueError::InvalidField(id) => id,
        _ => return 0,
    };
    request
        .fields
        .iter()
        .position(|field| &field.id == id)
        .and_then(|field| {
            panel
                .pages
                .iter()
                .position(|page| page.field == Some(field))
        })
        .unwrap_or(0)
}

/// 剩余时间文案：过期后只留状态
pub(crate) fn remaining(panel: &RequestPanel, now_ms: u64) -> String {
    match panel.expires_at_ms {
        None => String::new(),
        Some(deadline) => {
            let remaining = deadline.saturating_sub(now_ms);
            if remaining == 0 {
                t("chat.request_expired").to_owned()
            } else {
                format!(
                    "{} {}",
                    t("chat.request_remaining"),
                    tf(
                        "time.duration_second",
                        &[("s", &remaining.div_ceil(1000).to_string())]
                    )
                )
            }
        }
    }
}
