//! app → UI 的通知接口：换主题/语言/协议、开选择器、媒体落地、提示与失败
//!
//! 这些方法只改表现状态，不产生动作；需要回话的一律写 `Outcome`

use std::path::{Path, PathBuf};
#[cfg(feature = "media")]
use std::sync::Arc;

use tui_fs::git::BranchCatalog;
use tui_input::Keymap;
#[cfg(feature = "media")]
use tui_media::{Artwork, MediaError, MediaKey, MediaRequest};
use tui_model::{
    GoalState, ManageSupport, ModelSpec, ProviderProbeResult, ProviderSpec, SessionId, TurnId, caps,
};
#[cfg(feature = "media")]
use tui_render::{ImageEncodeError, ImageProtocol};
use tui_shell::{Action, AppState};

#[cfg(feature = "media")]
use crate::MediaMode;
use crate::attachment::MAX_ATTACHMENT_BYTES;
#[cfg(feature = "media")]
use crate::media;
#[cfg(feature = "media")]
use crate::media::ImageGeometry;
use crate::popups;
use crate::{FilePick, FilePickMode, Lang, SettingsView, Theme, ThemeChoice, Ui, UiAction, t, tf};
use rikka_tui::notification::NotificationKind;

impl Ui {
    pub fn focused(&self) -> bool {
        self.state.interaction.focused
    }

    pub fn theme(&self) -> Theme {
        self.state.prefs.theme
    }

    #[cfg(feature = "media")]
    pub fn media_mode(&self) -> MediaMode {
        self.state.prefs.media_mode
    }

    pub fn theme_catalog(&self) -> &[ThemeChoice] {
        &self.state.prefs.theme_catalog
    }

    /// 前端图标方案的唯一开关：真实像素图可用时为真
    #[cfg(feature = "media")]
    pub fn supports_images(&self) -> bool {
        self.state.prefs.image_protocol.is_graphics()
    }

    #[cfg(feature = "media")]
    pub fn image_protocol(&self) -> ImageProtocol {
        self.state.prefs.image_protocol
    }

    #[cfg(feature = "media")]
    pub fn image_cell_px(&self) -> (u16, u16) {
        self.state.prefs.image_cell_px
    }

    pub fn set_theme_catalog(&mut self, catalog: Vec<ThemeChoice>) {
        self.state.prefs.theme_catalog = catalog;
    }

    pub fn set_keymap(&mut self, keymap: Keymap<Action>) {
        self.state.prefs.keymap = keymap;
    }

    pub fn set_settings(&mut self, view: SettingsView) {
        self.state
            .views
            .page_state_mut(crate::screens::pages::Page::Settings)
            .settings
            .view = view;
    }

    pub fn manage_support_loaded(&mut self, support: ManageSupport) {
        self.state.views.providers_mut().set_support(support);
    }

    pub fn providers_loaded(&mut self, providers: Vec<ProviderSpec>) {
        self.state.views.providers_mut().set_providers(providers);
    }

    pub fn provider_saved(&mut self, provider: ProviderSpec) {
        self.state.views.providers_mut().set_saved(provider);
        self.toast(t("providers.saved"));
    }

    pub fn provider_removed(&mut self) {
        self.state.views.providers_mut().set_removed();
        self.toast(t("providers.removed"));
    }

    pub fn provider_probed(&mut self, result: ProviderProbeResult) {
        self.state.views.providers_mut().set_probe(result);
    }

    pub fn model_saved(&mut self, _model: ModelSpec) {
        self.state.views.providers_mut().set_model_saved();
        self.toast(t("providers.saved"));
    }

    pub fn manage_failed(&mut self, message: &str) {
        self.state
            .views
            .providers_mut()
            .set_failed(message.to_owned());
    }

    pub fn manage_models_refreshed(&mut self) {
        self.state.views.providers_mut().set_models_loaded();
    }

    pub fn settings_save_failed(&mut self, detail: &str) {
        self.action_failed(tf(
            "format.detail",
            &[("label", t("settings.save_failed")), ("detail", detail)],
        ));
    }

    /// 主题变化后媒体成品按旧色板着色，缓存整体作废；正文行由
    /// `RowsKey` 里的主题触发整块重建，不再借用媒体世代
    pub fn set_theme(&mut self, theme: Theme) {
        if self.state.prefs.theme == theme {
            return;
        }
        self.state.prefs.theme = theme;
        #[cfg(feature = "media")]
        self.state.media.clear();
    }

    /// 语言切换后正文行与媒体成品里的文案都过期：清缓存并整块重建
    pub fn set_language(&mut self, language: Lang) {
        if crate::i18n::current() == language {
            return;
        }
        crate::i18n::set_language(language);
        #[cfg(feature = "media")]
        self.state.media.clear();
        self.state.notifications.clear();
        for (_, view) in self.state.views.chats_mut() {
            view.rows_key = None;
            #[cfg(feature = "media")]
            {
                view.media_dirty_turns = (0..view.rows.turn_count()).collect();
                view.media_rev = view.media_rev.wrapping_add(1);
            }
        }
    }

    /// 时区只影响回合落款的时间，运行期不变，因此不触发整块重建
    pub fn set_utc_offset(&mut self, seconds: i32) {
        self.state.prefs.utc_offset_seconds = seconds;
    }

    /// 本机信息只在启动时下发一次：卡片首帧读它，之后靠 header 复用
    pub fn set_system_info(&mut self, info: crate::system::SystemInfo) {
        self.state.prefs.system = info;
    }

    #[cfg(feature = "media")]
    pub fn set_media_mode(&mut self, mode: MediaMode) {
        if self.state.prefs.media_mode == mode {
            return;
        }
        self.state.prefs.media_mode = mode;
        self.state
            .views
            .page_state_mut(crate::screens::pages::Page::Settings)
            .settings
            .view
            .media = mode;
        for (_, view) in self.state.views.chats_mut() {
            view.media_overrides.clear();
            view.media_dirty_turns = (0..view.rows.turn_count()).collect();
            view.media_rev = view.media_rev.wrapping_add(1);
        }
    }

    pub fn open_model(&mut self, app: &AppState, query: Option<String>) {
        self.open_picker(app, popups::PickerKind::Model, query);
    }

    pub fn open_agents(&mut self, app: &AppState, query: Option<String>) {
        self.open_picker(app, popups::PickerKind::Agent, query);
    }

    pub fn open_permission(&mut self, app: &AppState, query: Option<String>) {
        self.open_picker(app, popups::PickerKind::Permission, query);
    }

    pub fn open_effort(&mut self, app: &AppState, query: Option<String>) {
        self.open_picker(app, popups::PickerKind::Effort, query);
    }

    /// 打开回退列表；能力缺失、会话不空闲或投影不完整时不弹，交给调用方报错
    pub fn open_rewind(&mut self, app: &AppState, session: &SessionId, at: Option<TurnId>) {
        if !app.has(caps::SESSIONS_REWIND) {
            return;
        }
        let Some(entry) = app.sessions.get(session) else {
            return;
        };
        if entry.incomplete
            || entry.projection.is_none()
            || matches!(
                entry.meta.status,
                tui_model::SessionStatus::Working | tui_model::SessionStatus::Waiting
            )
        {
            return;
        }
        self.state
            .windows
            .set_session(session, Box::new(popups::open_rewind(entry, at.as_ref())));
    }

    /// 打开文件选择器；`start` 为空时从程序 cwd 起步
    pub fn open_file_picker(&mut self, mode: FilePickMode, start: Option<PathBuf>) {
        self.state.outbox.file_pick = None;
        let mut picker = popups::FilePickerOverlay::open(
            mode,
            start,
            self.state.prefs.file_picker_show_size,
            self.state.prefs.utc_offset_seconds,
        );
        for (kind, text) in picker.take_notices() {
            self.state.notifications.push(kind, text);
        }
        self.state.windows.set_global(Box::new(picker));
    }

    /// 大小列由配置文件决定，启动时下发；仅影响之后打开的窗口
    pub fn set_file_picker_size_column(&mut self, show: bool) {
        self.state.prefs.file_picker_show_size = show;
    }

    /// 代码文本是否按语言着色；由配置文件决定，切换后正文整块重建
    pub fn set_syntax(&mut self, enabled: bool) {
        self.state.prefs.syntax = enabled;
    }

    /// 取走一次文件选择结果；窗口关闭后由宿主在下一轮循环里调用
    pub fn take_file_pick(&mut self) -> Option<FilePick> {
        self.state.outbox.file_pick.take()
    }

    /// 系统文件选择器回传：只落到仍在等这个请求的选择器上；选中即落定并关窗
    pub fn system_pick_done(
        &mut self,
        request: u64,
        result: Result<Option<PathBuf>, String>,
    ) -> bool {
        let Some(outcome) = ({
            let Some(overlay) = self
                .state
                .windows
                .global_mut(popups::OverlayId::FILE_PICKER)
            else {
                return false;
            };
            let Some(picker) = overlay.as_file_picker_mut() else {
                return false;
            };
            picker.system_pick_done(request, result)
        }) else {
            return false;
        };
        for (kind, text) in outcome.notices {
            self.state.notifications.push(kind, text);
        }
        if let Some(pick) = outcome.file_pick {
            self.state.outbox.file_pick = Some(pick);
            self.state
                .windows
                .clear_global(popups::OverlayId::FILE_PICKER);
        }
        true
    }

    /// 取走绑定结算产生的宿主命令；宿主在下一轮循环里执行
    pub fn take_pending_actions(&mut self) -> Vec<UiAction> {
        std::mem::take(&mut self.state.outbox.actions)
    }

    /// 取走已消失的会话；宿主据此清掉自己持有的字节与解析缓存
    pub fn take_forgotten_sessions(&mut self) -> Vec<SessionId> {
        std::mem::take(&mut self.state.outbox.forgotten)
    }

    /// 底角 cwd 按钮的结果：只作用于下一次新建会话
    pub fn set_launchpad_cwd(&mut self, path: PathBuf) {
        let changed = {
            let launchpad = self.state.views.launchpad_mut();
            let changed = launchpad.effective_dir().as_deref() != Some(path.as_path());
            // 目录变了，原来目录上的待选分支不再适用
            if launchpad
                .branch_choice
                .as_ref()
                .is_some_and(|choice| choice.dir != path)
            {
                launchpad.branch_choice = None;
            }
            launchpad.cwd = Some(path);
            // 目录或分支刚变过：底角的分支缓存必须重读
            launchpad.invalidate_branch();
            changed
        };
        // 目录换了，分支浮层认的还是旧目录：收起，免得选出的待选被静默忽略
        if changed {
            self.state.windows.clear_global(popups::OverlayId::BRANCH);
        }
    }

    /// 分支目录取回：落地页还在、目录没变才打开浮层
    pub fn open_branch_manager(
        &mut self,
        _app: &AppState,
        dir: &Path,
        catalog: BranchCatalog,
    ) -> bool {
        if !matches!(self.focused_screen(), crate::Screen::Launchpad) {
            return false;
        }
        let launchpad = self.state.views.launchpad();
        if launchpad.effective_dir().as_deref() != Some(dir) {
            return false;
        }
        let choice = launchpad.branch_choice_for(Some(dir));
        self.state
            .windows
            .set_global(Box::new(popups::BranchOverlay::new(
                dir.to_path_buf(),
                catalog,
                choice,
            )));
        true
    }

    /// 分支落地失败：提示并还原提交时收起的草稿
    pub fn branch_start_failed(&mut self, message: &str) {
        self.action_failed(message);
        let launchpad = self.state.views.launchpad_mut();
        let Some(text) = launchpad.pending_raw.take() else {
            return;
        };
        if launchpad.draft.is_empty() {
            launchpad.draft.replace_text(&text);
            launchpad.field.touch();
        }
    }

    fn open_picker(&mut self, app: &AppState, kind: popups::PickerKind, query: Option<String>) {
        let session = self.focused_session(app).cloned();
        let attached = session.as_ref().and_then(|id| app.sessions.get(id));
        let launchpad = self.state.views.launchpad();
        let current = match (kind, attached) {
            (popups::PickerKind::Model, Some(entry)) => entry.meta.model.clone(),
            (popups::PickerKind::Agent, Some(entry)) => entry.meta.agent.clone(),
            (popups::PickerKind::Permission, Some(entry)) => entry
                .meta
                .permission
                .as_ref()
                .map(|permission| permission.mode.clone()),
            (popups::PickerKind::Effort, Some(entry)) => entry.meta.effort.clone(),
            (popups::PickerKind::Model, None) => launchpad.selected_model.clone(),
            (popups::PickerKind::Agent, None) => launchpad.selected_agent.clone(),
            // 权限没有落地页预选；落地页也不提供入口
            (popups::PickerKind::Permission, None) => None,
            (popups::PickerKind::Effort, None) => launchpad.selected_effort.clone(),
        };
        // 等级目录挂在模型上：会话内取当前模型，落地页取待选模型再退回目录默认项
        let model = if kind == popups::PickerKind::Effort {
            attached
                .and_then(|entry| entry.meta.model.clone())
                .or_else(|| launchpad.selected_model.clone())
                .or_else(|| {
                    app.models
                        .iter()
                        .find(|model| model.is_default)
                        .map(|model| model.id.clone())
                })
        } else {
            None
        };
        self.state
            .windows
            .set_global(Box::new(popups::PickerOverlay::new(
                kind,
                session,
                current,
                model,
                app,
                query.unwrap_or_default(),
            )));
    }

    /// A catalog landed (or capabilities changed): refresh or drop the picker.
    pub fn catalog_updated(&mut self, app: &AppState) {
        self.sync_picker(app);
    }

    pub fn clear_pending_selection(&mut self) {
        let launchpad = self.state.views.launchpad_mut();
        launchpad.selected_model = None;
        launchpad.selected_agent = None;
        launchpad.selected_effort = None;
        launchpad.branch_choice = None;
        launchpad.pending_raw = None;
    }

    pub fn model_unsupported(&mut self) {
        self.action_failed(t("model.unsupported"));
    }

    pub fn model_switch_unsupported(&mut self) {
        self.action_failed(t("model.switch_unsupported"));
    }

    pub fn agents_unsupported(&mut self) {
        self.action_failed(t("agents.unsupported"));
    }

    pub fn agents_switch_unsupported(&mut self) {
        self.action_failed(t("agents.switch_unsupported"));
    }

    pub fn permission_unsupported(&mut self) {
        self.action_failed(t("permission.unsupported"));
    }

    pub fn permission_session_required(&mut self) {
        self.action_failed(t("permission.session_required"));
    }

    pub fn effort_unsupported(&mut self) {
        self.action_failed(t("effort.unsupported"));
    }

    pub fn compact_unsupported(&mut self) {
        self.action_failed(t("compact.unsupported"));
    }

    /// `/skill:<name>` 要适配器声明 `skills.invoke`
    pub fn skill_unsupported(&mut self) {
        self.action_failed(t("skill.unsupported"));
    }

    /// `/skill` 或 `/skill:` 后面还没写名字：只提示形态，不开回合
    pub fn skill_usage(&mut self) {
        self.action_failed(t("skill.usage"));
    }

    pub fn goal_unsupported(&mut self) {
        self.action_failed(t("goal.unsupported"));
    }

    /// `/goal` 语法不通：`reason` 是文案键
    pub fn goal_invalid(&mut self, reason: &'static str) {
        self.action_failed(t(reason));
    }

    /// 带预算的目标要适配器声明 `goal.budget`
    pub fn goal_budget_unsupported(&mut self) {
        self.action_failed(t("goal.budget_unsupported"));
    }

    /// 设定与控制要适配器声明 `goal.control`
    pub fn goal_control_unsupported(&mut self) {
        self.action_failed(t("goal.control_unsupported"));
    }

    /// `/goal` 的状态回执：一行摘要，不占正文；没有目标也是一句话
    pub fn goal_status(&mut self, goal: Option<&GoalState>) {
        self.info(crate::format::goal_summary(goal));
    }

    /// 落地页的无目标/控制词：能设定，就提示 `/goal <目标>` 会新建会话
    pub fn goal_start_hint(&mut self) {
        self.info(t("goal.launchpad"));
    }

    /// 落地页的无目标/控制词：适配器只有 `goal.state`，只能先进会话再查
    pub fn goal_read_hint(&mut self) {
        self.info(t("goal.launchpad_read"));
    }

    /// 剪贴板里没有图，或者读不出来
    pub fn image_missing(&mut self) {
        self.info(t("input.image_empty"));
    }

    /// 远端会话：读到的不是用户眼前的剪贴板
    pub fn image_remote(&mut self) {
        self.info(t("input.image_remote"));
    }

    /// 剪贴板的图超过单张上限
    pub fn image_oversized(&mut self) {
        let limit = crate::attachment::mib(MAX_ATTACHMENT_BYTES);
        self.action_failed(tf("input.image_too_large", &[("limit", &limit)]));
    }

    /// 剪贴板读图结果：读到的字节落成 chip；超限只提示，草稿不动
    pub fn attach_image(
        &mut self,
        session: &SessionId,
        bytes: Vec<u8>,
        mime: &'static str,
    ) -> bool {
        let failure = match self.state.views.chat_mut(session) {
            Some(view) => match view.attach(bytes, mime) {
                Ok(()) => {
                    view.field.touch();
                    None
                }
                Err(reject) => Some(reject.message()),
            },
            None => return false,
        };
        if let Some(message) = failure {
            self.action_failed(message);
        }
        true
    }

    /// 动作失败：统一走右上角通知，不再占用状态行或页脚
    pub fn action_failed(&mut self, message: impl Into<String>) {
        self.state
            .notifications
            .push(NotificationKind::Error, message);
    }

    /// 中性信息：既不是操作成功回执，也不是失败
    pub fn info(&mut self, text: impl Into<String>) {
        self.state.notifications.push(NotificationKind::Info, text);
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.state
            .notifications
            .push(NotificationKind::Success, text);
    }

    pub fn copied(&mut self) {
        self.toast(t("toast.copied"));
    }

    /// 分叉成功后落到新会话：提示一句，说明草稿里的正是被分叉回合的提示词
    pub fn fork_done(&mut self) {
        self.toast(t("toast.forked"));
    }

    #[cfg(feature = "media")]
    pub fn media_ready(
        &mut self,
        session: &SessionId,
        key: MediaKey,
        artwork: Arc<Artwork>,
        cells: (u16, u16),
    ) {
        // 视图已随会话删除清掉：迟到的结果只该丢弃，不能再占一条死作用域的成品
        if self.state.views.chat(session).is_none() {
            return;
        }
        // 图形协议下的图片与栅格要等终端编码完成才能上屏；文本成品直接就绪
        let pending = self.state.prefs.image_protocol.is_graphics()
            && matches!(artwork.as_ref(), Artwork::Image(_) | Artwork::Raster(_));
        let scope = tui_cache::Scope::session(session.as_str());
        if !self.state.media.insert(key, scope, artwork, cells, pending) {
            return;
        }
        self.touch_media_rows(session, key);
    }

    /// 请求被同组新请求顶掉：只撤在途标记，不产生通知
    #[cfg(feature = "media")]
    pub fn media_dropped(&self, key: MediaKey) {
        self.state.media.forget(key);
    }

    #[cfg(feature = "media")]
    pub fn media_failed(&mut self, session: &SessionId, key: MediaKey, error: MediaError) {
        if self.state.views.chat(session).is_none() {
            return;
        }
        let scope = tui_cache::Scope::session(session.as_str());
        if let media::FailureOutcome::Recorded { affects_rows: true } =
            self.state.media.fail(key, scope, error)
        {
            self.touch_media_rows(session, key);
        }
    }

    /// 终端编码结果：成功只是可上屏，失败要换成行内文案
    #[cfg(feature = "media")]
    pub fn image_encoded(&mut self, key: MediaKey, result: Result<(), ImageEncodeError>) -> bool {
        match result {
            Ok(()) => self.state.media.mark_encoded(key),
            Err(error) => self.state.media.mark_encode_failed(key, error),
        }
    }

    /// 只有被正文行引用的成品才需要重建行；预览结果不碰行高
    #[cfg(feature = "media")]
    fn touch_media_rows(&mut self, session: &SessionId, key: MediaKey) {
        if let Some(view) = self.state.views.chat_mut(session)
            && let Some(turns) = view.rows.media_turns(key).cloned()
        {
            view.media_dirty_turns.extend(turns);
            view.media_rev = view.media_rev.wrapping_add(1);
        }
    }

    #[cfg(feature = "media")]
    pub fn take_media_requests(&self) -> Vec<MediaRequest> {
        self.state.media.take_requests()
    }

    /// 这一轮要投递的预取请求：只取焦点会话，每轮一小批，前台永远排在前面
    #[cfg(feature = "media")]
    pub fn take_prefetch(&mut self) -> Vec<MediaRequest> {
        let Some(session) = self.state.windows.focused_chat().cloned() else {
            return Vec::new();
        };
        let Some(view) = self.state.views.chat_mut(&session) else {
            return Vec::new();
        };
        let mut taken = Vec::new();
        while taken.len() < crate::screens::chat::view::PREFETCH_PER_TICK {
            let Some(request) = view.prefetch.pop_front() else {
                break;
            };
            taken.push(request);
        }
        taken
    }

    /// 预取结果落地：只写溢出池，不碰热层也不重建行
    ///
    /// 会话的视图已经关了就不收：队列已经作废，成品留着也没人用
    #[cfg(feature = "media")]
    pub fn media_warm(
        &mut self,
        session: &SessionId,
        key: MediaKey,
        artwork: Arc<Artwork>,
        cells: (u16, u16),
    ) {
        if self.state.views.chat(session).is_none() {
            return;
        }
        let scope = tui_cache::Scope::session(session.as_str());
        self.state.media.warm(key, scope, artwork, cells);
    }

    /// Switching protocol changes the paint path, so every cached row must be
    /// rebuilt; the cell size comes from the terminal separately.
    #[cfg(feature = "media")]
    pub fn set_image_protocol(&mut self, protocol: ImageProtocol) {
        if self.state.prefs.image_protocol == protocol {
            return;
        }
        self.state.prefs.image_protocol = protocol;
        self.state.media.reset_encodes();
        self.state.media.clear_pinned();
        self.state.logo_art.clear();
        for (_, view) in self.state.views.chats_mut() {
            view.rows_key = None;
            view.media_rev = view.media_rev.wrapping_add(1);
        }
    }

    /// Probe result for the real cell size; same invalidation as a protocol change
    #[cfg(feature = "media")]
    pub fn set_image_cell_px(&mut self, cell_px: (u16, u16)) {
        if self.state.prefs.image_cell_px == cell_px {
            return;
        }
        self.state.prefs.image_cell_px = cell_px;
        self.state.media.clear_pinned();
        self.state.logo_art.clear();
        for (_, view) in self.state.views.chats_mut() {
            view.rows_key = None;
            view.media_rev = view.media_rev.wrapping_add(1);
        }
    }

    /// 会话名片头像：宿主启动时按配置下发一次；变化后重建全部对话行
    #[cfg(feature = "media")]
    pub fn set_avatar(&mut self, avatar: tui_media::asset::AssetRef) {
        if self.state.prefs.avatar == Some(avatar) {
            return;
        }
        self.state.prefs.avatar = Some(avatar);
        for (_, view) in self.state.views.chats_mut() {
            view.rows_key = None;
            view.media_rev = view.media_rev.wrapping_add(1);
        }
    }

    /// 循环媒体默认路径；切换后所有会话的媒体块按新路径重建
    #[cfg(feature = "media")]
    pub fn cycle_media_mode(&mut self) {
        let next = self.state.prefs.media_mode.next();
        self.set_media_mode(next);
        if next == MediaMode::Graphics && !self.state.prefs.image_protocol.is_graphics() {
            self.action_failed(t("chat.graphics_unavailable"));
        }
    }

    /// 换档或改配置后所有会话的缩略图按新格盒重建
    #[cfg(feature = "media")]
    pub fn set_image_geometry(&mut self, geometry: ImageGeometry) {
        if self.state.prefs.image_geometry == geometry {
            return;
        }
        self.state.prefs.image_geometry = geometry;
        for (_, view) in self.state.views.chats_mut() {
            view.rows_key = None;
            view.media_rev = view.media_rev.wrapping_add(1);
        }
    }

    pub fn external_editor_saved(&mut self) {
        self.toast(t("toast.editor_saved"));
    }

    pub fn external_editor_unavailable(&mut self) {
        self.action_failed(t("external_editor.unavailable"));
    }

    pub fn external_editor_failed(&mut self, detail: &str) {
        self.action_failed(tf(
            "format.detail",
            &[("label", t("external_editor.failed")), ("detail", detail)],
        ));
    }

    pub fn external_editor_session_gone(&mut self) {
        self.action_failed(t("external_editor.session_gone"));
    }

    /// 外部编辑器读回：整体替换对应会话的草稿。会话是否还在由 app 判断
    /// 会话还没有视图时也要能写入：分叉回来的新会话在第一次渲染前就要带上草稿
    pub fn replace_draft(&mut self, session: &SessionId, text: &str) {
        let view = self.state.views.chat_entry(session);
        view.draft.replace_text(text);
    }

    /// 外部编辑器读回：落地页没有会话，草稿直接写回落地页
    pub fn replace_launchpad_draft(&mut self, text: &str) {
        let launchpad = self.state.views.launchpad_mut();
        launchpad.draft.replace_text(text);
        launchpad.field.touch();
    }

    /// 前端已接受发送：把草稿记入历史并清空
    pub fn prompt_sent(&mut self, session: &SessionId) {
        let Some(view) = self.state.views.chat_mut(session) else {
            return;
        };
        let text = view.draft.text().trim().to_owned();
        if text.is_empty() {
            return;
        }
        view.draft.push_history(&text);
        view.take_draft();
        view.field.touch();
    }

    /// 带附件的提交已发出：收起的草稿记入历史，不再被引用的字节释放
    pub fn prompt_accepted(&mut self, session: &SessionId) {
        let Some(view) = self.state.views.chat_mut(session) else {
            return;
        };
        let Some((draft, _)) = view.pending_prompt.take() else {
            return;
        };
        let text = draft.text().trim().to_owned();
        if !text.is_empty() {
            view.draft.push_history(&text);
        }
        view.prune_attachments();
        view.field.touch();
    }

    /// 带附件的提交失败：草稿与 chip 整体放回；已有新输入时不覆盖（同 `skill_rejected`）
    pub fn prompt_rejected(&mut self, session: &SessionId) {
        let Some(view) = self.state.views.chat_mut(session) else {
            return;
        };
        let Some((draft, attachments)) = view.pending_prompt.take() else {
            return;
        };
        if !view.draft.is_empty() {
            return;
        }
        view.draft = draft;
        view.attachments = attachments;
        view.field.touch();
    }

    /// 回退已生效（`session_rewound` 到达）：把该轮第一条用户文本回填草稿，
    /// 按历史窗口的习惯先清空
    pub fn rewind_prompt(&mut self, session: &SessionId, text: &str) {
        let Some(view) = self.state.views.chat_mut(session) else {
            return;
        };
        view.draft.clear();
        view.draft.insert_text(text);
        view.field.touch();
    }

    /// 技能被适配器拒绝：把提交时收走的草稿放回去。草稿已有新输入时不覆盖
    pub fn skill_rejected(&mut self, session: &SessionId) {
        let Some(view) = self.state.views.chat_mut(session) else {
            return;
        };
        let Some(text) = view.pending_skill.take() else {
            return;
        };
        if !view.draft.is_empty() {
            return;
        }
        view.draft.clear();
        view.draft.insert_text(&text);
        view.field.touch();
    }

    /// 发送失败：保留草稿，错误进右上角通知
    pub fn send_failed(&mut self, message: &str) {
        self.action_failed(message);
    }

    pub fn draft_text(&self, session: &SessionId) -> Option<&str> {
        self.state.views.chat(session).map(|view| view.draft.text())
    }
}

#[cfg(all(test, feature = "media"))]
mod tests {
    use super::*;

    #[test]
    fn image_capability_switch_updates_the_contract() {
        let mut ui = Ui::new();
        assert!(!ui.supports_images());
        assert_eq!(ui.image_cell_px(), (1, 2));

        ui.set_image_protocol(ImageProtocol::Sixel);
        assert!(ui.supports_images());
        assert_eq!(
            ui.image_cell_px(),
            (1, 2),
            "protocol switch must not guess cell px"
        );

        ui.set_image_cell_px((8, 16));
        assert_eq!(ui.image_cell_px(), (8, 16));

        ui.set_image_protocol(ImageProtocol::Halfblocks);
        assert!(!ui.supports_images());
        assert_eq!(
            ui.image_cell_px(),
            (8, 16),
            "the terminal owns the cell size"
        );
    }
}
