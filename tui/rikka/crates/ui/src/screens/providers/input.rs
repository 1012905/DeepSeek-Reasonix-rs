//! 供应商管理屏的键盘与命中

use tui_input::{Chord, KeyCode, KeyEvent, Modifiers, MouseButton, MouseEventKind};
use tui_model::SessionStatus;
use tui_shell::{Action, AppState};

use crate::i18n::t;
use crate::input::{CaretTarget, apply_edit};
use crate::shortcuts::Entry;
use crate::{Outcome, UiAction};

use super::{
    Confirm, EDIT_REGION, EditKind, FieldKey, Focus, ModelDraft, ModelKey, ProvidersView, RowKind,
    parse_headers,
};

pub(super) fn handle(
    state: &mut ProvidersView,
    app: &AppState,
    effects: &[crate::Effect],
) -> Outcome {
    let mut outcome = Outcome::default();
    state.rebuild_rows();
    for effect in effects {
        match effect {
            crate::Effect::Action(Action::Escape) => {
                escape(state, &mut outcome);
            }
            crate::Effect::Action(Action::SendPrompt) => {
                if state.confirm.is_some() {
                    confirm(state, app, &mut outcome, true);
                } else if state.is_editing() {
                    commit(state);
                } else {
                    activate(state, app, &mut outcome);
                }
            }
            crate::Effect::Action(Action::ScrollUp) => {
                move_right_axis(state, app, -1);
            }
            crate::Effect::Action(Action::ScrollDown) => {
                move_right_axis(state, app, 1);
            }
            crate::Effect::Action(Action::PageUp) => {
                move_page(state, app, -10);
            }
            crate::Effect::Action(Action::PageDown) => {
                move_page(state, app, 10);
            }
            crate::Effect::Action(_) => {}
            crate::Effect::Key(key) => {
                handle_key(state, app, *key, &mut outcome);
            }
            crate::Effect::Paste(paste) => {
                if state.is_editing()
                    && let Some(edit) = state.editing.as_mut()
                {
                    edit.editor.paste(&paste.text);
                }
            }
            crate::Effect::Caret { point, .. } => {
                // 点到输入框以外的文字也算点外面：先落值退出编辑
                if state.confirm.is_none() && state.is_editing() && point.region != EDIT_REGION {
                    blur(state);
                } else {
                    move_caret(state, effect);
                }
            }
            // 拖选正文等其他输入位：编辑同样收掉
            crate::Effect::SelectionChanged => {
                if state.confirm.is_none() && state.is_editing() {
                    blur(state);
                }
            }
            // 裸左键抬起（没有命中区也没有可选文字）：点空白也收掉编辑
            crate::Effect::Mouse(event)
                if state.confirm.is_none()
                    && state.is_editing()
                    && matches!(event.kind, MouseEventKind::Up(MouseButton::Left)) =>
            {
                blur(state);
            }
            crate::Effect::Hit { id, count, .. } => {
                handle_hit(state, app, id, *count, &mut outcome);
            }
            // 悬停只亮行，不挪选中：选中是唯一确认目标
            crate::Effect::Hover(target) => {
                let index = target.as_deref().and_then(|id| {
                    provider_hit(id).or_else(|| {
                        id.strip_prefix("providers:global:")
                            .and_then(|value| value.parse::<usize>().ok())
                    })
                });
                let len = if state.models_only() {
                    app.models.len()
                } else {
                    state.providers.len()
                };
                state.provider_cursor.set_hover(index, len);
            }
            crate::Effect::Scroll { target, lines, .. } => {
                let on_list = target.as_deref().is_some_and(|id| {
                    id == "providers-list"
                        || id.starts_with("providers:row:")
                        || id.starts_with("providers:global:")
                });
                if on_list {
                    let len = if state.models_only() {
                        app.models.len()
                    } else {
                        state.providers.len()
                    };
                    state.provider_cursor.scroll(*lines, len);
                }
            }
            crate::Effect::CopyText(_)
            | crate::Effect::CopyRefused(_)
            | crate::Effect::CopyFocus
            | crate::Effect::ControlC
            | crate::Effect::Mouse(_)
            | crate::Effect::Press { .. }
            | crate::Effect::Drag { .. }
            | crate::Effect::SelectionDrag { .. }
            | crate::Effect::Focus(_)
            | crate::Effect::Resize { .. }
            | crate::Effect::DragOver { .. }
            | crate::Effect::Drop { .. }
            | crate::Effect::DragCancel => {}
        }
    }
    outcome
}

/// 单键动作跟随焦点：新建/删除归左列表，模型动作归右卡片
fn list_actions(state: &ProvidersView) -> bool {
    state.narrow || state.focus == Focus::List
}

fn card_actions(state: &ProvidersView) -> bool {
    state.narrow || state.models_only() || state.focus == Focus::Card
}

fn handle_key(
    state: &mut ProvidersView,
    app: &AppState,
    key: KeyEvent,
    outcome: &mut Outcome,
) -> bool {
    // Ctrl+S 在编辑中也要先落值再保存，所以排在编辑分支前面；面板与确认框仍是模态
    if key.modifiers.ctrl && !key.modifiers.alt && matches!(key.code, KeyCode::Char('s' | 'S')) {
        if state.can_save() {
            request_save(state, app, outcome, false);
            return true;
        }
        return false;
    }
    if state.is_editing() {
        return edit_key(state, key);
    }
    // 编辑态挂空了（行被重建掉）就丢掉，不再拦键盘
    state.settle_edit();
    if key.modifiers.ctrl || key.modifiers.alt {
        return false;
    }
    if state.confirm.is_some() {
        match key.code {
            KeyCode::Char('y') => confirm(state, app, outcome, true),
            KeyCode::Char('n') | KeyCode::Esc => {
                state.confirm = None;
                state.pending_remove = None;
            }
            _ => {}
        }
        return true;
    }
    match key.code {
        KeyCode::Up => move_right_axis(state, app, -1),
        KeyCode::Down => move_right_axis(state, app, 1),
        KeyCode::PageUp => move_page(state, app, -10),
        KeyCode::PageDown => move_page(state, app, 10),
        KeyCode::Tab => cycle_focus(state, false),
        KeyCode::BackTab => cycle_focus(state, true),
        KeyCode::Enter => {
            activate(state, app, outcome);
            true
        }
        KeyCode::Left => move_left_axis(state, app, -1),
        KeyCode::Right => move_left_axis(state, app, 1),
        KeyCode::Char(' ') => toggle_selected(state),
        KeyCode::Char('n') => {
            if list_actions(state) {
                state.new_provider()
            } else {
                false
            }
        }
        KeyCode::Char('d') if list_actions(state) && state.can_remove() => {
            request_remove(state, outcome, false);
            true
        }
        KeyCode::Char('a') => {
            if state.probe.is_some() {
                toggle_all(state)
            } else if card_actions(state) {
                add_model(state)
            } else {
                false
            }
        }
        KeyCode::Char('r') if card_actions(state) => {
            request_probe(state, outcome);
            true
        }
        _ => false,
    }
}

fn edit_key(state: &mut ProvidersView, key: KeyEvent) -> bool {
    match key.code {
        KeyCode::Enter => {
            commit(state);
            true
        }
        KeyCode::Tab => {
            commit(state);
            // 提交后走下一行：面板里走面板行，卡片里走正文行
            if state.panel_open() {
                state.move_panel(1);
            } else {
                state.move_in_focus(1);
            }
            true
        }
        KeyCode::Esc => {
            state.cancel_edit();
            true
        }
        _ => {
            let Some(edit) = state.editing.as_mut() else {
                return false;
            };
            apply_edit(&crate::Effect::Key(key), &mut edit.editor, None)
        }
    }
}

/// 落值退出编辑：没改内容也要收掉编辑态，光标不留在不被聚焦的行上，
/// 下一次按键也不该落进半开的编辑态
fn blur(state: &mut ProvidersView) {
    state.settle_edit();
}

/// 编辑中的点击落点：按输入位的显示窗口换回编辑器偏移
fn move_caret(state: &mut ProvidersView, effect: &crate::Effect) -> bool {
    let window = state.field_window;
    let Some(edit) = state.editing.as_mut() else {
        return false;
    };
    let target = CaretTarget {
        region: EDIT_REGION,
        window,
        len: edit.editor.text().len(),
    };
    apply_edit(effect, &mut edit.editor, Some(target))
}

fn escape(state: &mut ProvidersView, outcome: &mut Outcome) {
    if state.confirm.take().is_some() {
        state.pending_remove = None;
        return;
    }
    if state.editing.take().is_some() {
        return;
    }
    if state.probe.take().is_some() {
        state.panel_selected = 0;
        state.rebuild_rows();
        return;
    }
    if state.model.take().is_some() {
        state.panel_selected = 0;
        state.rebuild_rows();
        return;
    }
    if state.dirty {
        state.load_draft();
        outcome.info(t("providers.discarded").to_owned());
        state.error = None;
        return;
    }
    if state.narrow && state.narrow_detail {
        state.narrow_detail = false;
        state.focus = Focus::List;
        return;
    }
    outcome.back();
}

fn cycle_focus(state: &mut ProvidersView, reverse: bool) -> bool {
    if state.is_editing() {
        // 编辑中的 Tab 由 `edit_key` 先接走
        return false;
    }
    state.settle_edit();
    if state.panel_open() {
        // 面板里 Tab 走下一项；编辑中的 Tab 由 `edit_key` 先接走
        return state.move_panel(if reverse { -1 } else { 1 });
    }
    if state.narrow {
        state.narrow_detail = !state.narrow_detail;
        state.focus = if state.narrow_detail {
            Focus::Card
        } else {
            Focus::List
        };
        return true;
    }
    let next = if reverse {
        match state.focus {
            Focus::List => {
                if state.has_rows_in(Focus::Actions) {
                    Focus::Actions
                } else {
                    Focus::Card
                }
            }
            Focus::Card => Focus::List,
            Focus::Actions => Focus::Card,
        }
    } else {
        match state.focus {
            Focus::List => Focus::Card,
            Focus::Card => {
                if state.has_rows_in(Focus::Actions) {
                    Focus::Actions
                } else {
                    Focus::List
                }
            }
            Focus::Actions => Focus::List,
        }
    };
    state.set_focus(next);
    true
}

/// 左栏的选中：正常模式换供应商，仅模型模式换模型；脏草稿由 preview 拦下
fn move_left_column(state: &mut ProvidersView, app: &AppState, delta: i32) -> bool {
    if delta == 0 || state.confirm.is_some() || state.is_editing() || state.panel_open() {
        return false;
    }
    state.settle_edit();
    let total = if state.models_only() {
        app.models.len()
    } else {
        state.providers.len()
    };
    if total == 0 {
        return false;
    }
    let current = state.provider_cursor.selected();
    let next = if delta < 0 {
        current.saturating_sub(delta.unsigned_abs() as usize)
    } else {
        (current + delta as usize).min(total - 1)
    };
    if next == current {
        return false;
    }
    if state.models_only() {
        state.provider_cursor.select(next, total);
        return true;
    }
    // 被脏草稿拦下也算一次动作：错误要上屏，不能等下一次输入
    state.preview_provider(next);
    true
}

/// ←→ 归左栏：双栏时换供应商并把键盘带回左栏，到边界也回；
/// 窄屏单栏仍是列表/详情进出
fn move_left_axis(state: &mut ProvidersView, app: &AppState, delta: i32) -> bool {
    if state.panel_open() || state.is_editing() {
        return false;
    }
    state.settle_edit();
    if state.narrow {
        if state.narrow_detail {
            if delta < 0 {
                state.narrow_detail = false;
                state.set_focus(Focus::List);
                return true;
            }
            return false;
        }
        if delta > 0 && state.draft.is_some() {
            state.narrow_detail = true;
            state.set_focus(Focus::Card);
            return true;
        }
        return false;
    }
    if state.models_only() {
        return false;
    }
    let moved = move_left_column(state, app, delta);
    let refocus = state.focus != Focus::List;
    state.focus = Focus::List;
    moved || refocus
}

/// ↑↓ 归右栏：双栏时把键盘带进卡片并上下走；单栏时走仅有的列表
fn move_right_axis(state: &mut ProvidersView, app: &AppState, delta: i32) -> bool {
    if state.confirm.is_some() || state.is_editing() {
        return false;
    }
    state.settle_edit();
    if state.panel_open() {
        return state.move_panel(delta);
    }
    if state.narrow {
        if state.narrow_detail {
            return state.move_card(delta);
        }
        return move_left_column(state, app, delta);
    }
    if state.models_only() || state.draft.is_none() {
        return move_left_column(state, app, delta);
    }
    if state.rows.is_empty() {
        return false;
    }
    let moved = state.move_card(delta);
    let refocus = state.focus == Focus::List;
    if refocus {
        state.focus = state.rows[state.selected].focus();
    }
    moved || refocus
}

/// PgUp/PgDn 移动当前焦点那一栏，不换栏
fn move_page(state: &mut ProvidersView, app: &AppState, delta: i32) -> bool {
    if state.confirm.is_some() || state.is_editing() {
        return false;
    }
    state.settle_edit();
    if state.panel_open() {
        return state.move_panel(delta);
    }
    if state.narrow {
        if state.narrow_detail {
            return state.move_card(delta);
        }
        return move_left_column(state, app, delta);
    }
    if state.focus == Focus::List || state.models_only() || state.draft.is_none() {
        return move_left_column(state, app, delta);
    }
    state.move_card(delta)
}

fn activate(state: &mut ProvidersView, app: &AppState, outcome: &mut Outcome) {
    state.settle_edit();
    if state.probe.is_some() {
        apply_probe(state);
        return;
    }
    if state.model.is_some() {
        let Some(row) = state.panel_rows.get(state.panel_selected).cloned() else {
            return;
        };
        if let RowKind::ModelField(key) = row.kind {
            model_field(state, key, outcome);
        }
        return;
    }
    if state.focus == Focus::List && !state.narrow_detail {
        let index = state.provider_cursor.selected();
        if state.models_only() {
            open_global_model(state, app, index);
        } else {
            state.open_provider(index);
        }
        return;
    }
    let Some(row) = state.rows.get(state.selected).cloned() else {
        return;
    };
    match row.kind {
        RowKind::Field(key) => provider_field(state, key),
        RowKind::ProviderModel(index) => open_provider_model(state, index),
        RowKind::AddModel => {
            add_model(state);
        }
        RowKind::FetchModels => request_probe(state, outcome),
        RowKind::Save => request_save(state, app, outcome, false),
        RowKind::ModelField(key) => model_field(state, key, outcome),
        RowKind::Probe(_) => {}
    }
}

fn provider_field(state: &mut ProvidersView, key: FieldKey) {
    if state.readonly(key) {
        return;
    }
    match key {
        FieldKey::Protocol => {
            cycle_choice(state);
        }
        FieldKey::ApiKey => {
            let Some(draft) = &state.draft else {
                return;
            };
            let value = draft.api_key.clone();
            state.start_edit(EditKind::Provider(key), value, true);
        }
        _ => {
            let value = state.provider_value(key);
            state.start_edit(EditKind::Provider(key), value, false);
        }
    }
}

fn model_field(state: &mut ProvidersView, key: ModelKey, outcome: &mut Outcome) {
    match key {
        ModelKey::Image => {
            if let Some(model) = &mut state.model {
                if model.spec.input.iter().any(|kind| kind == "image") {
                    model.spec.input.retain(|kind| kind != "image");
                } else {
                    model.spec.input.push("image".to_owned());
                }
                model.touched = true;
            }
        }
        ModelKey::Done => finish_model(state, outcome),
        ModelKey::Id if state.model.as_ref().is_some_and(|model| !model.is_new) => {}
        _ => {
            let value = state.model_value(key);
            state.start_edit(EditKind::Model(key), value, false);
        }
    }
}

fn cycle_choice(state: &mut ProvidersView) -> bool {
    if state.panel_open() || !state.editable() {
        return false;
    }
    if state.selected_row_is_protocol() {
        let choices = state.current_protocols().to_vec();
        if choices.is_empty() {
            return false;
        }
        let current = state
            .draft
            .as_ref()
            .and_then(|draft| draft.spec.protocol.clone());
        let index = current
            .as_ref()
            .and_then(|id| choices.iter().position(|choice| &choice.id == id))
            .unwrap_or(0);
        let next = (index + 1) % choices.len();
        if let Some(draft) = &mut state.draft {
            draft.spec.protocol = Some(choices[next].id.clone());
            state.dirty = true;
            return true;
        }
    }
    false
}

fn toggle_selected(state: &mut ProvidersView) -> bool {
    if state.probe.is_some() {
        return toggle_candidate(state);
    }
    let Some(row) = state.panel_rows.get(state.panel_selected) else {
        return false;
    };
    if let (RowKind::ModelField(ModelKey::Image), Some(model)) = (row.kind, &mut state.model) {
        if model.spec.input.iter().any(|kind| kind == "image") {
            model.spec.input.retain(|kind| kind != "image");
        } else {
            model.spec.input.push("image".to_owned());
        }
        model.touched = true;
        return true;
    }
    false
}

fn toggle_candidate(state: &mut ProvidersView) -> bool {
    let index = state.panel_selected;
    let Some(probe) = &mut state.probe else {
        return false;
    };
    if !probe.selected.remove(&index) {
        probe.selected.insert(index);
    }
    state.rebuild_rows();
    true
}

fn toggle_all(state: &mut ProvidersView) -> bool {
    let Some(probe) = &mut state.probe else {
        return false;
    };
    if probe.selected.len() == probe.result.models.len() {
        probe.selected.clear();
    } else {
        probe.selected = (0..probe.result.models.len()).collect();
    }
    state.rebuild_rows();
    true
}

fn open_provider_model(state: &mut ProvidersView, index: usize) {
    state.settle_edit();
    if !state.editable() {
        state.error = Some(t("providers.read_only").to_owned());
        return;
    }
    let Some(model) = state
        .draft
        .as_ref()
        .and_then(|draft| draft.spec.models.get(index))
        .cloned()
    else {
        return;
    };
    state.model = Some(ModelDraft {
        efforts_text: model.efforts.join(", "),
        spec: model,
        is_new: false,
        touched: false,
    });
    state.panel_selected = 0;
    state.rebuild_rows();
}

fn open_global_model(state: &mut ProvidersView, app: &AppState, index: usize) {
    state.settle_edit();
    let Some(model) = app.models.get(index).cloned() else {
        return;
    };
    state.model = Some(ModelDraft {
        efforts_text: model.efforts.join(", "),
        spec: model,
        is_new: false,
        touched: false,
    });
    state.panel_selected = 0;
    state.focus = Focus::Card;
    state.narrow_detail = true;
    state.rebuild_rows();
}

fn add_model(state: &mut ProvidersView) -> bool {
    state.settle_edit();
    if state.awaiting || !state.editable() || !state.model_support().create {
        return false;
    }
    state.model = Some(ModelDraft {
        spec: tui_model::ModelSpec {
            id: String::new(),
            label: String::new(),
            provider: None,
            description: None,
            is_default: false,
            efforts: Vec::new(),
            context_window: None,
            max_output_tokens: None,
            input: vec!["text".to_owned()],
        },
        efforts_text: String::new(),
        is_new: true,
        touched: false,
    });
    state.panel_selected = 0;
    state.focus = Focus::Card;
    state.narrow_detail = true;
    state.rebuild_rows();
    true
}

fn finish_model(state: &mut ProvidersView, outcome: &mut Outcome) {
    state.settle_edit();
    let Some(model) = state.model.as_mut() else {
        return;
    };
    model.spec.id = model.spec.id.trim().to_owned();
    if model.spec.id.is_empty() {
        state.error = Some(t("providers.model_id_required").to_owned());
        return;
    }
    if model.spec.label.trim().is_empty() {
        model.spec.label = model.spec.id.clone();
    }
    model.spec.efforts = model
        .efforts_text
        .split(',')
        .map(str::trim)
        .filter(|effort| !effort.is_empty())
        .map(str::to_owned)
        .collect();
    if !model.spec.input.iter().any(|kind| kind == "text") {
        model.spec.input.insert(0, "text".to_owned());
    }
    let spec = model.spec.clone();
    let is_new = model.is_new;
    let touched = model.touched;

    if state.models_only() {
        outcome.actions.push(UiAction::SaveModel { model: spec });
        state.awaiting = true;
        state.error = None;
        state.model = None;
        return;
    }

    let id = spec.id.clone();
    let Some(draft) = &mut state.draft else {
        return;
    };
    if is_new {
        draft.spec.models.push(spec);
    } else if let Some(slot) = draft
        .spec
        .models
        .iter_mut()
        .find(|existing| existing.id == spec.id)
    {
        *slot = spec;
    } else {
        draft.spec.models.push(spec);
    }
    if touched || is_new {
        state.dirty = true;
    }
    state.model = None;
    state.error = None;
    state.focus = Focus::Card;
    state.rebuild_rows();
    if let Some(index) = state
        .draft
        .as_ref()
        .and_then(|draft| draft.spec.models.iter().position(|model| model.id == id))
        && let Some(position) = state
            .rows
            .iter()
            .position(|row| row.kind == RowKind::ProviderModel(index))
    {
        state.selected = position;
    }
}

fn apply_probe(state: &mut ProvidersView) {
    state.settle_edit();
    let Some(probe) = state.probe.take() else {
        return;
    };
    let Some(draft) = &mut state.draft else {
        return;
    };
    let mut added = false;
    for (index, model) in probe.result.models.iter().enumerate() {
        if !probe.selected.contains(&index) {
            continue;
        }
        if draft
            .spec
            .models
            .iter()
            .any(|existing| existing.id == model.id)
        {
            continue;
        }
        let mut model = model.clone();
        if !draft.spec.models.iter().any(|existing| existing.is_default) && !model.is_default {
            model.is_default = draft.spec.models.is_empty();
        }
        draft.spec.models.push(model);
        added = true;
    }
    state.panel_selected = 0;
    if added {
        state.dirty = true;
    }
    state.rebuild_rows();
}

fn request_save(state: &mut ProvidersView, app: &AppState, outcome: &mut Outcome, force: bool) {
    state.settle_edit();
    if state.awaiting {
        return;
    }
    let Some(draft) = state.draft.clone() else {
        return;
    };
    let mut provider = draft.spec.clone();
    provider.id = provider.id.trim().to_owned();
    if provider.id.is_empty() {
        state.error = Some(t("providers.id_required").to_owned());
        return;
    }
    if provider
        .base_url
        .as_deref()
        .is_none_or(|url| url.trim().is_empty())
        && state.fields().base_url
    {
        state.error = Some(t("providers.base_url_required").to_owned());
        return;
    }
    // 不开放修改时保持读到的原样，不解析输入框里的文本
    if state.fields().headers {
        provider.headers = match parse_headers(&draft.headers_text) {
            Ok(headers) => headers,
            Err(error) => {
                state.error = Some(error);
                return;
            }
        };
    }
    let mut seen = std::collections::BTreeSet::new();
    for model in &mut provider.models {
        model.id = model.id.trim().to_owned();
        if model.id.is_empty() {
            state.error = Some(t("providers.model_id_required").to_owned());
            return;
        }
        if !seen.insert(model.id.clone()) {
            state.error = Some(format!("duplicate model `{}`", model.id));
            return;
        }
        if model.label.trim().is_empty() {
            model.label = model.id.clone();
        }
        model.provider = Some(provider.id.clone());
    }
    let running = app
        .sessions
        .iter()
        .any(|entry| entry.meta.status == SessionStatus::Working);
    if running && !force {
        state.confirm = Some(Confirm::Save);
        return;
    }
    let api_key = (!draft.api_key.trim().is_empty()).then(|| draft.api_key.trim().to_owned());
    if api_key.is_some() {
        provider.has_key = true;
    }
    outcome
        .actions
        .push(UiAction::SaveProvider { provider, api_key });
    state.awaiting = true;
    state.confirm = None;
    state.error = None;
}

fn request_remove(state: &mut ProvidersView, outcome: &mut Outcome, force: bool) {
    state.settle_edit();
    if state.awaiting
        || !state
            .provider_support()
            .is_some_and(|support| support.remove)
    {
        return;
    }
    let Some(draft) = &state.draft else {
        return;
    };
    if draft.is_new {
        return;
    }
    if !draft.spec.removable {
        state.error = Some(t("providers.read_only").to_owned());
        return;
    }
    if !force {
        state.pending_remove = Some(draft.spec.id.clone());
        state.confirm = Some(Confirm::Remove);
        return;
    }
    let Some(id) = state.pending_remove.clone() else {
        return;
    };
    outcome.actions.push(UiAction::RemoveProvider { id });
    state.awaiting = true;
    state.confirm = None;
    state.error = None;
}

fn request_probe(state: &mut ProvidersView, outcome: &mut Outcome) {
    state.settle_edit();
    if state.awaiting || !state.editable() {
        return;
    }
    if !state
        .provider_support()
        .is_some_and(|support| support.probe)
    {
        return;
    }
    let Some(draft) = state.draft.clone() else {
        return;
    };
    let base_url = draft
        .spec
        .base_url
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    if base_url.is_empty() {
        state.error = Some(t("providers.base_url_required").to_owned());
        return;
    }
    let headers = if state.fields().headers {
        match parse_headers(&draft.headers_text) {
            Ok(headers) => headers,
            Err(error) => {
                state.error = Some(error);
                return;
            }
        }
    } else {
        draft.spec.headers.clone()
    };
    outcome.actions.push(UiAction::ProbeProvider {
        provider: (!draft.is_new).then(|| draft.spec.id.clone()),
        protocol: draft.spec.protocol.clone(),
        base_url,
        headers,
        api_key: (!draft.api_key.trim().is_empty()).then(|| draft.api_key.trim().to_owned()),
    });
    state.awaiting = true;
    state.error = None;
}

fn confirm(state: &mut ProvidersView, app: &AppState, outcome: &mut Outcome, force: bool) {
    match state.confirm {
        Some(Confirm::Save) => request_save(state, app, outcome, force),
        Some(Confirm::Remove) => request_remove(state, outcome, force),
        None => {}
    }
}

fn commit(state: &mut ProvidersView) -> bool {
    state.commit_edit()
}

fn handle_hit(
    state: &mut ProvidersView,
    app: &AppState,
    id: &str,
    count: u8,
    outcome: &mut Outcome,
) {
    if state.confirm.is_some() {
        match id {
            "providers:confirm" => confirm(state, app, outcome, true),
            "providers:cancel" => {
                state.confirm = None;
                state.pending_remove = None;
            }
            _ => {}
        }
        return;
    }
    if state.panel_open() {
        handle_panel_hit(state, app, id, outcome);
        return;
    }
    // 字段行自己决定要不要打断编辑：点别处一律先落值
    if !id.starts_with("providers:form:") && id != "providers:discard" {
        state.settle_edit();
    }
    if let Some(index) = provider_hit(id) {
        if index < state.providers.len() {
            if count >= 2 {
                state.open_provider_with(index, true);
            } else {
                // 单击只选条目并把键盘留在列表：竖条要保留焦点色
                let same = index == state.provider_cursor.selected() && state.draft.is_some();
                if same || state.preview_provider_with(index, true) {
                    state.focus = Focus::List;
                }
            }
        }
        return;
    }
    if let Some(index) = id
        .strip_prefix("providers:global:")
        .and_then(|value| value.parse::<usize>().ok())
    {
        open_global_model(state, app, index);
        return;
    }
    if let Some((index, value)) = form_hit(id) {
        // 编辑中只有值区（输入框）保持聚焦；点同行标签、行内空白都先落值退出
        if state.editing_row() == Some(index) {
            if value {
                return;
            }
            state.settle_edit();
            return;
        }
        state.settle_edit();
        state.selected = index.min(state.rows.len().saturating_sub(1));
        let model_row = matches!(
            state.rows.get(state.selected).map(|row| row.kind),
            Some(RowKind::ProviderModel(_))
        );
        state.focus = match state.rows.get(state.selected).map(|row| row.kind) {
            Some(RowKind::Save) => Focus::Actions,
            _ => Focus::Card,
        };
        // 模型行单击只选中，双击才进编辑器；字段与动作行仍单击即执行
        if model_row && count < 2 {
            return;
        }
        // 单击即执行这一行：字段进编辑、模型开面板、动作栏直接生效
        activate(state, app, outcome);
        return;
    }
    match id {
        "providers:new" => {
            state.new_provider();
        }
        "providers:add" => {
            add_model(state);
        }
        "providers:fetch" => request_probe(state, outcome),
        "providers:save" => request_save(state, app, outcome, false),
        "providers:discard" => {
            state.load_draft();
            state.dirty = false;
            outcome.info(t("providers.discarded").to_owned());
            state.error = None;
            state.rebuild_rows();
        }
        "providers:back" => {
            state.narrow_detail = false;
            state.focus = Focus::List;
        }
        "hint:providers:focus" => {
            cycle_focus(state, false);
        }
        "hint:providers:new" => {
            state.new_provider();
        }
        "hint:providers:add" => {
            add_model(state);
        }
        "hint:providers:fetch" => request_probe(state, outcome),
        "hint:providers:remove" => request_remove(state, outcome, false),
        "hint:providers:save" => request_save(state, app, outcome, false),
        "hint:providers:back" => escape(state, outcome),
        _ => {}
    }
}

fn handle_panel_hit(state: &mut ProvidersView, app: &AppState, id: &str, outcome: &mut Outcome) {
    // 面板里的字段行与卡片同一套：编辑中只有值区保持聚焦，点标签或别的行先落值
    if let Some((index, value)) = form_hit(id) {
        if state.editing_row() == Some(index) {
            if value {
                return;
            }
            state.settle_edit();
            return;
        }
        state.settle_edit();
        state.panel_selected = index.min(state.panel_rows.len().saturating_sub(1));
        activate(state, app, outcome);
        return;
    }
    state.settle_edit();
    match id {
        "providers:probe:apply" => apply_probe(state),
        "providers:panel:close" => escape(state, outcome),
        _ => {}
    }
    if let Some(index) = id
        .strip_prefix("providers:probe:")
        .and_then(|value| value.parse::<usize>().ok())
    {
        state.panel_selected = index.min(state.panel_rows.len().saturating_sub(1));
        toggle_candidate(state);
    }
}

/// 字段行命中：`providers:form:<行>` 是行壳（标签与行内空白），
/// `providers:form:<行>:value` 只盖值区（输入框）
fn form_hit(id: &str) -> Option<(usize, bool)> {
    let rest = id.strip_prefix("providers:form:")?;
    match rest.strip_suffix(":value") {
        Some(index) => index.parse().ok().map(|index| (index, true)),
        None => rest.parse().ok().map(|index| (index, false)),
    }
}

fn provider_hit(id: &str) -> Option<usize> {
    id.strip_prefix("providers:row:")
        .and_then(|value| value.parse::<usize>().ok())
}

pub(super) fn claims(state: &ProvidersView, key: KeyEvent) -> bool {
    if state.is_editing() {
        return true;
    }
    if key.modifiers.ctrl && !key.modifiers.alt && matches!(key.code, KeyCode::Char('s' | 'S')) {
        return state.can_save();
    }
    if key.modifiers.ctrl || key.modifiers.alt {
        return false;
    }
    match key.code {
        KeyCode::Left => state.can_move_left(),
        KeyCode::Right => state.can_move_right(),
        KeyCode::Char('n') => list_actions(state),
        KeyCode::Char('d') => list_actions(state) && state.can_remove(),
        KeyCode::Char('a') => state.probe.is_some() || card_actions(state),
        KeyCode::Char('r') => card_actions(state),
        _ => matches!(
            key.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Tab
                | KeyCode::BackTab
                | KeyCode::Enter
                | KeyCode::Esc
                | KeyCode::Char(' ')
                | KeyCode::Char('y')
        ),
    }
}

pub(super) fn sheet_entries(state: &ProvidersView) -> Vec<Entry> {
    let bare = |code| Chord::new(code, Modifiers::NONE);
    let mut entries = vec![
        Entry::new(
            vec![bare(KeyCode::Up), bare(KeyCode::Down)],
            t("shortcut.move").to_owned(),
        ),
        Entry::new(vec![bare(KeyCode::Enter)], t("shortcut.select").to_owned()),
    ];
    if state.can_move_left() && state.can_move_right() {
        entries.push(Entry::new(
            vec![bare(KeyCode::Left), bare(KeyCode::Right)],
            t("shortcut.provider").to_owned(),
        ));
    }
    if !state.is_editing()
        && state.editable()
        && state.model_support().create
        && card_actions(state)
    {
        entries.push(Entry::new(
            vec![bare(KeyCode::Char('a'))],
            t("providers.add_model").to_owned(),
        ));
    }
    entries.push(Entry::new(
        vec![bare(KeyCode::Tab)],
        t("shortcut.focus").to_owned(),
    ));
    if state.can_save() {
        entries.push(Entry::new(
            vec![Chord::new(KeyCode::Char('s'), Modifiers::ctrl())],
            t("providers.save").to_owned(),
        ));
    }
    entries.push(Entry::key(KeyCode::Esc, t("shortcut.back").to_owned()));
    entries
}
