//! 供应商管理屏：/provide 命令入口，宽屏左列表右卡片，窄屏列表/详情两级
//!
//! 数据来自适配器的 `manage.support`、`providers.list` 与 `models.list`；这里只
//! 存编辑草稿，保存与探测都转成 `UiAction` 交给 app。卡片行与浮层行分开存：
//! 模型编辑面板打开时，卡片仍按供应商草稿原样铺在底下

mod card;
mod input;
mod list;
mod panels;
mod view;

use std::collections::{BTreeMap, BTreeSet};

use tui_model::{
    ManageSupport, ModelSpec, ProtocolChoice, ProviderFields, ProviderProbeResult, ProviderSpec,
    ProviderSupport,
};
use tui_render::{Rect, TextCache};
use tui_shell::AppState;

use crate::Outcome;
use crate::focus::{FocusEdit, TextFocus, ViewRoute};
use crate::i18n::t;
use crate::view::{Cx, Surface, View};
use rikka_tui::editor::{Editor, EditorSpec};
use rikka_tui::field::FieldWindow;
use rikka_tui::list::ListCursor;

/// 双栏与单栏的分界：卡片内宽撑得下五列表格
pub(crate) const SPLIT_MIN_WIDTH: u16 = 96;
/// 左列表与卡片之间：一列竖线加一列留白
pub(crate) const LIST_GAP: u16 = 2;
/// 字段标签列与值的起点：标签之后空三列再落值
pub(crate) const LABEL_WIDTH: u16 = 12;
pub(crate) const VALUE_X: u16 = 16;
const EDIT_REGION: &str = "providers-edit";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Focus {
    /// 左列表：↑↓ 换供应商
    #[default]
    List,
    /// 卡片正文：字段、模型表与表下工具行
    Card,
    /// 卡片底部动作栏：保存、删除
    Actions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Confirm {
    Save,
    Remove,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FieldKey {
    Id,
    Label,
    Protocol,
    BaseUrl,
    Headers,
    ApiKey,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ModelKey {
    Id,
    Label,
    Context,
    MaxOutput,
    Image,
    Efforts,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RowKind {
    Field(FieldKey),
    ProviderModel(usize),
    AddModel,
    FetchModels,
    Save,
    ModelField(ModelKey),
    Probe(usize),
}

#[derive(Debug, Clone)]
pub(crate) struct Row {
    pub kind: RowKind,
    pub label: String,
}

impl Row {
    /// 动作栏的行与正文行分开聚焦：Tab 停在动作栏时只认保存与删除
    fn in_focus(&self, focus: Focus) -> bool {
        match focus {
            Focus::List => false,
            Focus::Card => !matches!(self.kind, RowKind::Save),
            Focus::Actions => matches!(self.kind, RowKind::Save),
        }
    }

    /// 方向键走右栏时，焦点跟着行所属的分区走
    fn focus(&self) -> Focus {
        match self.kind {
            RowKind::Save => Focus::Actions,
            _ => Focus::Card,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ProviderDraft {
    pub spec: ProviderSpec,
    pub api_key: String,
    pub headers_text: String,
    pub is_new: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ModelDraft {
    pub spec: ModelSpec,
    pub efforts_text: String,
    pub is_new: bool,
    /// 面板里改过东西：取消不落草稿，完成才置脏
    pub touched: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct ProbeState {
    pub result: ProviderProbeResult,
    pub selected: BTreeSet<usize>,
}

#[derive(Debug)]
pub(crate) struct EditState {
    pub editor: Editor,
    pub kind: EditKind,
    pub masked: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditKind {
    Provider(FieldKey),
    Model(ModelKey),
}

impl EditKind {
    /// 这份编辑落在哪种行上：编辑态只对同一种行成立
    fn row(self) -> RowKind {
        match self {
            EditKind::Provider(key) => RowKind::Field(key),
            EditKind::Model(key) => RowKind::ModelField(key),
        }
    }
}

#[derive(Default)]
pub(crate) struct ProvidersView {
    pub support: Option<ManageSupport>,
    pub providers: Vec<ProviderSpec>,
    pub support_loaded: bool,
    pub providers_loaded: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub provider_cursor: ListCursor,
    pub focus: Focus,
    /// 卡片行与卡片上的选中
    pub rows: Vec<Row>,
    pub selected: usize,
    /// 浮层行与浮层里的选中
    pub panel_rows: Vec<Row>,
    pub panel_selected: usize,
    pub editing: Option<EditState>,
    pub draft: Option<ProviderDraft>,
    pub model: Option<ModelDraft>,
    pub probe: Option<ProbeState>,
    pub dirty: bool,
    pub narrow: bool,
    pub narrow_detail: bool,
    pub confirm: Option<Confirm>,
    pub awaiting: bool,
    /// 模型表的窗口起点：选中滚出表底时跟着走
    pub scroll: u16,
    pub field_window: FieldWindow,
    pub pending_remove: Option<String>,
}

impl ProvidersView {
    pub(crate) fn provider_support(&self) -> Option<&ProviderSupport> {
        self.support
            .as_ref()
            .and_then(|support| support.provider.as_ref())
    }

    pub(crate) fn models_only(&self) -> bool {
        self.support
            .as_ref()
            .is_some_and(|support| support.provider.is_none())
    }

    fn selected_provider(&self) -> Option<&ProviderSpec> {
        self.providers.get(self.provider_cursor.selected())
    }

    pub(crate) fn current_protocols(&self) -> &[ProtocolChoice] {
        self.provider_support()
            .map(|support| support.protocols.as_slice())
            .unwrap_or_default()
    }

    pub(crate) fn fields(&self) -> ProviderFields {
        self.provider_support()
            .map(|support| support.fields)
            .unwrap_or_default()
    }

    pub(crate) fn model_support(&self) -> tui_model::ModelSupport {
        self.support
            .as_ref()
            .map(|support| {
                support
                    .provider
                    .as_ref()
                    .map_or(support.models, |provider| provider.models)
            })
            .unwrap_or_default()
    }

    /// 模型编辑面板或拉取面板占着屏：卡片与外框都不收键盘
    pub(crate) fn panel_open(&self) -> bool {
        self.probe.is_some() || self.model.is_some()
    }

    pub(crate) fn provider_name(&self) -> String {
        let Some(draft) = &self.draft else {
            return t("providers.new").to_owned();
        };
        if !draft.spec.label.trim().is_empty() {
            draft.spec.label.clone()
        } else if !draft.spec.id.trim().is_empty() {
            draft.spec.id.clone()
        } else {
            t("providers.new").to_owned()
        }
    }

    pub(crate) fn set_support(&mut self, support: ManageSupport) {
        self.support_loaded = true;
        self.loading = false;
        self.error = None;
        self.editing = None;
        if support.provider.is_none() {
            self.focus = Focus::List;
            self.narrow_detail = false;
        }
        self.support = Some(support);
        if self.draft.is_none() && !self.models_only() {
            self.load_draft();
        }
        self.rebuild_rows();
    }

    pub(crate) fn set_providers(&mut self, providers: Vec<ProviderSpec>) {
        self.providers_loaded = true;
        self.loading = false;
        self.error = None;
        let current = self.selected_provider().map(|provider| provider.id.clone());
        self.providers = providers;
        if self.providers.is_empty() {
            self.provider_cursor.select(0, 0);
            self.draft = None;
            self.rebuild_rows();
            return;
        }
        let index = current
            .and_then(|id| self.providers.iter().position(|provider| provider.id == id))
            .unwrap_or(0);
        self.provider_cursor.select(index, self.providers.len());
        if !self.dirty {
            self.load_draft();
        }
        self.rebuild_rows();
    }

    pub(crate) fn set_saved(&mut self, provider: ProviderSpec) {
        self.awaiting = false;
        self.error = None;
        let id = provider.id.clone();
        let index = self
            .providers
            .iter()
            .position(|existing| existing.id == provider.id);
        match index {
            Some(index) => self.providers[index] = provider,
            None => self.providers.push(provider),
        }
        let index = self
            .providers
            .iter()
            .position(|existing| existing.id == id)
            .unwrap_or(0);
        self.provider_cursor.select(index, self.providers.len());
        self.dirty = false;
        self.load_draft();
        self.rebuild_rows();
    }

    pub(crate) fn set_removed(&mut self) {
        let id = self.pending_remove.take();
        if let Some(id) = id.as_deref() {
            self.providers.retain(|provider| provider.id != id);
        }
        self.awaiting = false;
        self.error = None;
        self.provider_cursor.clamp(self.providers.len());
        self.dirty = false;
        self.load_draft();
        self.rebuild_rows();
    }

    pub(crate) fn set_probe(&mut self, result: ProviderProbeResult) {
        self.awaiting = false;
        self.error = None;
        self.settle_edit();
        let selected = (0..result.models.len()).collect();
        self.probe = Some(ProbeState { result, selected });
        self.focus = Focus::Card;
        self.panel_selected = 0;
        self.rebuild_rows();
    }

    pub(crate) fn set_failed(&mut self, message: String) {
        self.awaiting = false;
        self.error = Some(message);
    }

    pub(crate) fn set_model_saved(&mut self) {
        self.awaiting = false;
        self.error = None;
        self.editing = None;
        self.model = None;
        self.dirty = false;
        self.focus = Focus::List;
        self.narrow_detail = false;
        self.rebuild_rows();
    }

    pub(crate) fn set_models_loaded(&mut self) {
        self.loading = false;
        self.error = None;
        self.rebuild_rows();
    }

    fn load_draft(&mut self) {
        self.editing = None;
        self.draft = match self.selected_provider() {
            Some(provider) => Some(ProviderDraft {
                spec: provider.clone(),
                api_key: String::new(),
                headers_text: headers_text(&provider.headers),
                is_new: false,
            }),
            None => self.new_draft(),
        };
        self.model = None;
        self.probe = None;
        self.selected = 0;
        self.panel_selected = 0;
        self.scroll = 0;
        self.confirm = None;
    }

    fn new_draft(&mut self) -> Option<ProviderDraft> {
        let support = self.provider_support()?;
        if !support.create {
            return None;
        }
        let protocol = support.protocols.first().map(|choice| choice.id.clone());
        Some(ProviderDraft {
            spec: ProviderSpec {
                id: String::new(),
                label: String::new(),
                protocol,
                base_url: None,
                headers: BTreeMap::new(),
                has_key: false,
                editable: true,
                removable: true,
                models: Vec::new(),
            },
            api_key: String::new(),
            headers_text: String::new(),
            is_new: true,
        })
    }

    fn new_provider(&mut self) -> bool {
        self.settle_edit();
        if !self
            .provider_support()
            .is_some_and(|support| support.create)
        {
            return false;
        }
        if self.dirty {
            self.error = Some(t("providers.discard_first").to_owned());
            return true;
        }
        self.draft = self.new_draft();
        self.focus = Focus::Card;
        self.narrow_detail = true;
        self.dirty = true;
        self.selected = 0;
        self.rebuild_rows();
        true
    }

    /// 换一条供应商：光标与草稿一起走；有未保存修改时先拦下
    fn preview_provider(&mut self, index: usize) -> bool {
        self.preview_provider_with(index, false)
    }

    /// 鼠标点行时保留窗口位置，键盘换行时让窗口重新贴住光标
    fn preview_provider_with(&mut self, index: usize, keep_window: bool) -> bool {
        self.settle_edit();
        if self.dirty {
            self.error = Some(t("providers.discard_first").to_owned());
            return false;
        }
        let Some(provider) = self.providers.get(index).cloned() else {
            return false;
        };
        let headers = headers_text(&provider.headers);
        let len = self.providers.len();
        if keep_window {
            self.provider_cursor.select_keeping_window(index, len);
        } else {
            self.provider_cursor.select(index, len);
        }
        self.draft = Some(ProviderDraft {
            spec: provider,
            api_key: String::new(),
            headers_text: headers,
            is_new: false,
        });
        self.model = None;
        self.probe = None;
        self.selected = 0;
        self.scroll = 0;
        self.error = None;
        self.rebuild_rows();
        true
    }

    /// 打开一条：焦点交给卡片；停在同一行时保留已经改过的草稿
    fn open_provider(&mut self, index: usize) {
        self.open_provider_with(index, false)
    }

    fn open_provider_with(&mut self, index: usize, keep_window: bool) {
        self.settle_edit();
        let same = index == self.provider_cursor.selected() && self.draft.is_some();
        if !same && !self.preview_provider_with(index, keep_window) {
            return;
        }
        self.focus = Focus::Card;
        self.narrow_detail = self.narrow;
        self.rebuild_rows();
    }

    pub(crate) fn rebuild_rows(&mut self) {
        self.rows.clear();
        self.panel_rows.clear();
        if let Some(probe) = &self.probe {
            for (index, model) in probe.result.models.iter().enumerate() {
                self.panel_rows.push(Row {
                    kind: RowKind::Probe(index),
                    label: model_name(model),
                });
            }
        } else if let Some(model) = &self.model {
            let fields = self.model_support().fields;
            push_model_field(&mut self.panel_rows, ModelKey::Id, t("providers.model_id"));
            if fields.label {
                push_model_field(
                    &mut self.panel_rows,
                    ModelKey::Label,
                    t("providers.model_label"),
                );
            }
            if fields.context_window {
                push_model_field(
                    &mut self.panel_rows,
                    ModelKey::Context,
                    t("providers.context"),
                );
            }
            if fields.max_output_tokens {
                push_model_field(
                    &mut self.panel_rows,
                    ModelKey::MaxOutput,
                    t("providers.max_output"),
                );
            }
            if fields.input {
                self.panel_rows.push(Row {
                    kind: RowKind::ModelField(ModelKey::Image),
                    label: t("providers.input_image").to_owned(),
                });
            }
            if fields.efforts {
                push_model_field(
                    &mut self.panel_rows,
                    ModelKey::Efforts,
                    t("providers.efforts"),
                );
            }
            self.panel_rows.push(Row {
                kind: RowKind::ModelField(ModelKey::Done),
                label: t("providers.model_done").to_owned(),
            });
            let _ = model;
        }
        if let Some(draft) = &self.draft {
            let fields = self.fields();
            self.rows.push(Row {
                kind: RowKind::Field(FieldKey::Id),
                label: t("providers.field.id").to_owned(),
            });
            if fields.label {
                self.rows.push(Row {
                    kind: RowKind::Field(FieldKey::Label),
                    label: t("providers.field.label").to_owned(),
                });
            }
            if fields.protocol && !self.current_protocols().is_empty() {
                self.rows.push(Row {
                    kind: RowKind::Field(FieldKey::Protocol),
                    label: t("providers.field.protocol").to_owned(),
                });
            }
            if fields.base_url {
                self.rows.push(Row {
                    kind: RowKind::Field(FieldKey::BaseUrl),
                    label: t("providers.field.base_url").to_owned(),
                });
            }
            if fields.headers {
                self.rows.push(Row {
                    kind: RowKind::Field(FieldKey::Headers),
                    label: t("providers.field.headers").to_owned(),
                });
            }
            if fields.api_key {
                self.rows.push(Row {
                    kind: RowKind::Field(FieldKey::ApiKey),
                    label: t("providers.field.api_key").to_owned(),
                });
            }
            for (index, model) in draft.spec.models.iter().enumerate() {
                self.rows.push(Row {
                    kind: RowKind::ProviderModel(index),
                    label: model_name(model),
                });
            }
            if self.model_support().create && self.editable() {
                self.rows.push(Row {
                    kind: RowKind::AddModel,
                    label: t("providers.add_model").to_owned(),
                });
            }
            if self.model_support().fetch
                && self.editable()
                && self.provider_support().is_some_and(|support| support.probe)
            {
                self.rows.push(Row {
                    kind: RowKind::FetchModels,
                    label: t("providers.fetch_models").to_owned(),
                });
            }
            if self.editable() {
                self.rows.push(Row {
                    kind: RowKind::Save,
                    label: t("providers.save").to_owned(),
                });
            }
        }
        self.clamp_selected();
    }

    fn clamp_selected(&mut self) {
        if self.panel_open() {
            if self.panel_rows.is_empty() {
                self.panel_selected = 0;
            } else {
                self.panel_selected = self.panel_selected.min(self.panel_rows.len() - 1);
            }
            return;
        }
        if self.rows.is_empty() {
            self.selected = 0;
            return;
        }
        self.selected = self.selected.min(self.rows.len() - 1);
        if self.focus == Focus::List {
            return;
        }
        if !self.rows[self.selected].in_focus(self.focus) {
            let focus = self.focus;
            let target = self.rows.iter().position(|row| row.in_focus(focus));
            if let Some(index) = target {
                self.selected = index;
            }
        }
    }

    /// 换焦点时把选中带进新的分区：正文取第一条，动作栏取最后一条（保存与删除）
    fn set_focus(&mut self, focus: Focus) {
        self.settle_edit();
        self.focus = focus;
        if focus == Focus::List {
            return;
        }
        if !self
            .rows
            .get(self.selected)
            .is_some_and(|row| row.in_focus(focus))
        {
            let target = self.rows.iter().position(|row| row.in_focus(focus));
            if let Some(index) = target {
                self.selected = index;
            }
        }
    }

    /// 当前分区里还有没有可选行：没有动作就不让 Tab 停在动作栏
    fn has_rows_in(&self, focus: Focus) -> bool {
        self.rows.iter().any(|row| row.in_focus(focus))
    }

    /// 双栏时 ← 总有动作：窄屏详情回列表，宽屏移动左栏
    pub(crate) fn can_move_left(&self) -> bool {
        if self.panel_open() {
            return false;
        }
        if self.narrow {
            return self.narrow_detail;
        }
        !self.models_only()
    }

    /// 双栏时 → 总有动作：窄屏列表进详情，宽屏移动左栏
    pub(crate) fn can_move_right(&self) -> bool {
        if self.panel_open() {
            return false;
        }
        if self.narrow {
            return !self.narrow_detail && self.draft.is_some();
        }
        !self.models_only()
    }

    pub(crate) fn has_row(&self, kind: RowKind) -> bool {
        self.rows.iter().any(|row| row.kind == kind)
    }

    /// Ctrl+S 只在不被面板与确认框挡住时可用：底栏提示、速查与按键共用这一条
    pub(crate) fn can_save(&self) -> bool {
        self.confirm.is_none() && !self.panel_open() && self.has_row(RowKind::Save)
    }

    /// 删除只走底栏 `d`：底栏提示按同一条判据出现
    pub(crate) fn can_remove(&self) -> bool {
        self.provider_support()
            .is_some_and(|support| support.remove)
            && self
                .draft
                .as_ref()
                .is_some_and(|draft| !draft.is_new && draft.spec.removable)
    }

    /// 编辑提交后 Tab 落到当前分区的下一行，不跨进动作栏
    fn move_in_focus(&mut self, delta: i32) -> bool {
        if self.rows.is_empty() || delta == 0 || self.focus == Focus::List {
            return false;
        }
        let focus = self.focus;
        let step: isize = if delta < 0 { -1 } else { 1 };
        let mut remaining = delta.unsigned_abs();
        let mut index = self.selected;
        let mut moved = false;
        while remaining > 0 {
            let next = index as isize + step;
            if next < 0 || next as usize >= self.rows.len() {
                break;
            }
            index = next as usize;
            if self.rows[index].in_focus(focus) {
                self.selected = index;
                moved = true;
                remaining -= 1;
            }
        }
        moved
    }

    /// ↑↓ 走右栏：正文、模型表与动作栏是一条连续的纵向列表，焦点跟着行
    fn move_card(&mut self, delta: i32) -> bool {
        if self.rows.is_empty() || delta == 0 {
            return false;
        }
        let last = self.rows.len() - 1;
        let next = if delta < 0 {
            self.selected.saturating_sub(delta.unsigned_abs() as usize)
        } else {
            (self.selected + delta as usize).min(last)
        };
        if next == self.selected {
            return false;
        }
        self.selected = next;
        self.focus = self.rows[next].focus();
        true
    }

    fn move_panel(&mut self, delta: i32) -> bool {
        if self.panel_rows.is_empty() || delta == 0 {
            return false;
        }
        let last = self.panel_rows.len() - 1;
        let next = if delta < 0 {
            self.panel_selected
                .saturating_sub(delta.unsigned_abs() as usize)
        } else {
            (self.panel_selected + delta as usize).min(last)
        };
        let changed = next != self.panel_selected;
        self.panel_selected = next;
        changed
    }

    pub(crate) fn provider_value(&self, key: FieldKey) -> String {
        let Some(draft) = &self.draft else {
            return String::new();
        };
        match key {
            FieldKey::Id => draft.spec.id.clone(),
            FieldKey::Label => draft.spec.label.clone(),
            FieldKey::Protocol => draft
                .spec
                .protocol
                .as_deref()
                .and_then(|id| {
                    self.current_protocols()
                        .iter()
                        .find(|choice| choice.id == id)
                        .map(|choice| choice.label.clone())
                })
                .unwrap_or_else(|| draft.spec.protocol.clone().unwrap_or_default()),
            FieldKey::BaseUrl => draft.spec.base_url.clone().unwrap_or_default(),
            FieldKey::Headers => draft.headers_text.clone(),
            FieldKey::ApiKey => {
                if !draft.api_key.is_empty() {
                    "*".repeat(draft.api_key.len())
                } else if draft.spec.has_key {
                    "••••••••".to_owned()
                } else {
                    String::new()
                }
            }
        }
    }

    pub(crate) fn model_value(&self, key: ModelKey) -> String {
        let Some(model) = &self.model else {
            return String::new();
        };
        match key {
            ModelKey::Id => model.spec.id.clone(),
            ModelKey::Label => model.spec.label.clone(),
            ModelKey::Context => model
                .spec
                .context_window
                .map(|value| value.to_string())
                .unwrap_or_default(),
            ModelKey::MaxOutput => model
                .spec
                .max_output_tokens
                .map(|value| value.to_string())
                .unwrap_or_default(),
            ModelKey::Image => {
                if model.spec.input.iter().any(|kind| kind == "image") {
                    t("providers.on").to_owned()
                } else {
                    t("providers.off").to_owned()
                }
            }
            ModelKey::Efforts => model.efforts_text.clone(),
            ModelKey::Done => String::new(),
        }
    }

    /// 表单可改：仅模型模式没有供应商表单，新建看 create，已存看 update 与这条的 editable
    pub(crate) fn editable(&self) -> bool {
        let Some(draft) = &self.draft else {
            return self.models_only();
        };
        let Some(support) = self.provider_support() else {
            return false;
        };
        if draft.is_new {
            support.create
        } else {
            support.update && draft.spec.editable
        }
    }

    pub(crate) fn readonly(&self, key: FieldKey) -> bool {
        if !self.editable() {
            return true;
        }
        match key {
            FieldKey::Id => self.draft.as_ref().is_some_and(|draft| !draft.is_new),
            _ => false,
        }
    }

    fn selected_row_is_protocol(&self) -> bool {
        matches!(
            self.rows.get(self.selected).map(|row| row.kind),
            Some(RowKind::Field(FieldKey::Protocol))
        )
    }

    /// 编辑态落在当前选中行上才作数：卡片看 `selected`，面板看 `panel_selected`
    fn anchored_edit(&self) -> Option<&EditState> {
        let edit = self.editing.as_ref()?;
        let (rows, anchor) = match edit.kind {
            EditKind::Provider(_) => (&self.rows, self.selected),
            EditKind::Model(_) => (&self.panel_rows, self.panel_selected),
        };
        rows.get(anchor)
            .is_some_and(|row| row.kind == edit.kind.row())
            .then_some(edit)
    }

    /// 正在编辑的行号；与 `selected`/`panel_selected` 同一份
    fn editing_row(&self) -> Option<usize> {
        let edit = self.anchored_edit()?;
        Some(match edit.kind {
            EditKind::Provider(_) => self.selected,
            EditKind::Model(_) => self.panel_selected,
        })
    }

    pub(crate) fn is_editing(&self) -> bool {
        self.anchored_edit().is_some()
    }

    /// 渲染用：这一行此刻正握着编辑器
    pub(crate) fn editing_on(&self, row: RowKind, index: usize) -> bool {
        self.anchored_edit()
            .is_some_and(|edit| edit.kind.row() == row)
            && self.editing_row() == Some(index)
    }

    /// 收尾编辑：还挂在当前行上就落值，挂空了直接丢
    fn settle_edit(&mut self) -> bool {
        if self.editing.is_none() {
            return false;
        }
        if self.is_editing() {
            self.commit_edit()
        } else {
            self.editing = None;
            false
        }
    }

    fn start_edit(&mut self, kind: EditKind, value: String, masked: bool) -> bool {
        if self.awaiting {
            return false;
        }
        let mut editor = Editor::new(EditorSpec::single());
        if !value.is_empty() {
            editor.insert_text(&value);
        }
        self.editing = Some(EditState {
            editor,
            kind,
            masked,
        });
        self.field_window = FieldWindow::default();
        true
    }

    fn commit_edit(&mut self) -> bool {
        let Some(edit) = self.editing.take() else {
            return false;
        };
        let text = edit.editor.text().to_owned();
        match edit.kind {
            EditKind::Provider(key) => self.commit_provider_field(key, text),
            EditKind::Model(key) => self.commit_model_field(key, text),
        }
    }

    fn commit_provider_field(&mut self, key: FieldKey, text: String) -> bool {
        let old = match key {
            FieldKey::ApiKey => self
                .draft
                .as_ref()
                .map(|draft| draft.api_key.clone())
                .unwrap_or_default(),
            _ => self.provider_value(key),
        };
        let Some(draft) = &mut self.draft else {
            return false;
        };
        if old == text {
            return false;
        }
        match key {
            FieldKey::Id => draft.spec.id = text.trim().to_owned(),
            FieldKey::Label => draft.spec.label = text.trim().to_owned(),
            FieldKey::BaseUrl => {
                let value = text.trim();
                draft.spec.base_url = (!value.is_empty()).then(|| value.to_owned());
            }
            FieldKey::Headers => draft.headers_text = text,
            FieldKey::ApiKey => draft.api_key = text,
            FieldKey::Protocol => {}
        }
        self.dirty = true;
        self.error = None;
        true
    }

    fn commit_model_field(&mut self, key: ModelKey, text: String) -> bool {
        let old = self.model_value(key);
        let Some(model) = &mut self.model else {
            return false;
        };
        if old == text {
            return false;
        }
        match key {
            ModelKey::Id => model.spec.id = text.trim().to_owned(),
            ModelKey::Label => model.spec.label = text.trim().to_owned(),
            ModelKey::Context => {
                model.spec.context_window = text.trim().parse::<u64>().ok();
            }
            ModelKey::MaxOutput => {
                model.spec.max_output_tokens = text.trim().parse::<u64>().ok();
            }
            ModelKey::Efforts => model.efforts_text = text,
            ModelKey::Image | ModelKey::Done => {}
        }
        model.touched = true;
        self.error = None;
        true
    }

    fn cancel_edit(&mut self) {
        self.editing = None;
    }
}

fn push_model_field(rows: &mut Vec<Row>, key: ModelKey, label: &str) {
    rows.push(Row {
        kind: RowKind::ModelField(key),
        label: label.to_owned(),
    });
}

pub(crate) fn model_name(model: &ModelSpec) -> String {
    if model.label.trim().is_empty() {
        model.id.clone()
    } else {
        model.label.clone()
    }
}

/// 左列表第二行：只留协议；协议缺省时写占位
pub(crate) fn provider_meta(provider: &ProviderSpec) -> String {
    provider.protocol.clone().unwrap_or_else(|| "—".to_owned())
}

/// 模型行的第二段：id 与两个容量；容量用短单位，右列才排得齐
pub(crate) fn model_meta(model: &ModelSpec) -> String {
    let mut parts = vec![model.id.clone()];
    if let Some(context) = model.context_window {
        parts.push(format!("ctx {}", short_tokens(context)));
    }
    if let Some(output) = model.max_output_tokens {
        parts.push(format!("out {}", short_tokens(output)));
    }
    if model.input.iter().any(|kind| kind == "image") {
        parts.push("image".to_owned());
    }
    parts.join(" · ")
}

/// token 数按显示宽度收成短单位：`128k`、`1M`；不足一千原样
pub(crate) fn short_tokens(value: u64) -> String {
    if value >= 1_000_000 {
        format!("{}M", value / 1_000_000)
    } else if value >= 1_000 {
        format!("{}k", value / 1_000)
    } else {
        value.to_string()
    }
}

fn headers_text(headers: &BTreeMap<String, String>) -> String {
    headers
        .iter()
        .map(|(name, value)| format!("{name}: {value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

fn parse_headers(text: &str) -> Result<BTreeMap<String, String>, String> {
    let mut headers = BTreeMap::new();
    for part in text.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let Some((name, value)) = part.split_once(':') else {
            return Err(t("providers.bad_headers").to_owned());
        };
        let name = name.trim();
        if name.is_empty() {
            return Err(t("providers.bad_headers").to_owned());
        }
        headers.insert(name.to_owned(), value.trim().to_owned());
    }
    Ok(headers)
}

impl View for ProvidersView {
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, _cache: &mut TextCache) -> Outcome {
        input::handle(self, cx.app, std::slice::from_ref(msg))
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface {
        self.narrow = area.width < SPLIT_MIN_WIDTH;
        if self.narrow && !self.narrow_detail {
            self.focus = Focus::List;
            self.editing = None;
        }
        self.rebuild_rows();
        view::render_providers(self, cx, area, cache)
    }

    fn text_focus(&self) -> Option<TextFocus<'_>> {
        let edit = self.anchored_edit()?;
        Some(TextFocus {
            region: std::borrow::Cow::Borrowed(EDIT_REGION),
            editor: &edit.editor,
            window: self.field_window,
        })
    }

    fn edit(&mut self, edit: FocusEdit) -> bool {
        if self.anchored_edit().is_none() {
            return false;
        }
        let Some(state) = self.editing.as_mut() else {
            return false;
        };
        edit.apply(&mut state.editor)
    }

    fn route(&self) -> ViewRoute {
        if self.is_editing() {
            ViewRoute::EDITING
        } else {
            ViewRoute::NONE
        }
    }

    fn claims(&self, _app: &AppState, key: tui_input::KeyEvent) -> bool {
        input::claims(self, key)
    }

    fn shortcuts(&self, _app: &AppState) -> Vec<crate::shortcuts::Entry> {
        input::sheet_entries(self)
    }
}
