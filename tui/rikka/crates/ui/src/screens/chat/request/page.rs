//! 页模型：把 `UiRequest` 摊平成「一题一页」
//!
//! 有字段的表单每字段一页；无字段的请求（审批、单选、确认）只有一页，选项来自
//! `UiRequest::options`。页只描述这一页长什么样，答案与交互状态在面板里

use tui_model::{RequestKind, UiField, UiFieldKind, UiOption, UiRequest};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PageKind {
    Choice { multiple: bool },
    Text { multiline: bool },
    Bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Page {
    /// 在 `request.fields` 里的下标；`None` 表示用 `request.options`
    pub(crate) field: Option<usize>,
    /// 标签页文字：字段 label，审批用标题
    pub(crate) tab: String,
    /// 题面：字段 description，缺省用 label；无字段请求用 body
    pub(crate) prompt: String,
    pub(crate) kind: PageKind,
    pub(crate) options: Vec<UiOption>,
    pub(crate) custom: bool,
    pub(crate) placeholder: Option<String>,
    pub(crate) max_len: Option<u32>,
}

pub(crate) fn build(request: &UiRequest) -> Vec<Page> {
    if request.kind == RequestKind::Form && !request.fields.is_empty() {
        return request
            .fields
            .iter()
            .enumerate()
            .map(|(index, field)| field_page(index, field))
            .collect();
    }
    vec![Page {
        field: None,
        tab: request.title.clone(),
        prompt: request.body.clone(),
        kind: PageKind::Choice { multiple: false },
        options: request.options.clone(),
        custom: request.custom,
        placeholder: None,
        max_len: None,
    }]
}

fn field_page(index: usize, field: &UiField) -> Page {
    let kind = match field.kind {
        UiFieldKind::Text => PageKind::Text { multiline: false },
        UiFieldKind::Multiline => PageKind::Text { multiline: true },
        UiFieldKind::Bool => PageKind::Bool,
        UiFieldKind::Select => PageKind::Choice {
            multiple: field.multiple,
        },
    };
    Page {
        field: Some(index),
        tab: field.label.clone(),
        prompt: field
            .description
            .clone()
            .unwrap_or_else(|| field.label.clone()),
        kind,
        options: field.options.clone(),
        custom: field.kind == UiFieldKind::Select && field.custom,
        placeholder: field.placeholder.clone(),
        max_len: field.max_len,
    }
}
