//! 焦点归属：谁在收键盘，以及 Ctrl+C 在它上面找什么
//!
//! 每屏可能摆着好几个 `Editor`（对话草稿、全屏草稿、表单字段、反馈行、搜索、
//! 重命名），同一时刻只有一个收键盘。路由给它画 caret、渲染按它画选区、
//! Ctrl+C 按它取选区或清正文——三处都从这里问，不再各自枚举一遍
//!
//! 答案只有一个来源：栈顶可见窗口，否则焦点列的视图。窗口没有输入位（确认框、
//! 选择器、列表类）时返回 `None`，键盘就此落到窗口上，背后的草稿不再接手
//!
//! 写操作只有两种，见 `FocusEdit`：取消选区与清空正文。两者都就地落在宿主上，
//! 宿主自己收尾（搜索清词后列表要回全量）

use std::borrow::Cow;

#[cfg(feature = "vim")]
use tui_input::KeyEvent;
use tui_render::TextPoint;
use tui_shell::AppState;

use crate::popups::{Overlay, TextSlot};
use crate::screens::chat::OVERLAY_DRAFT_ID;
use crate::{RouteInfo, Screen, Ui};
use rikka_tui::editor::Editor;
use rikka_tui::field::{FieldWindow, mode_tag_window};

/// 当前收键盘的输入位：区域名、编辑器与显示映射
///
/// `region` 是 `Frame::texts` 里的区域名；文件选择器的路径位是带会话前缀的动态名，
/// 对话草稿与全屏草稿是常量
pub(crate) struct TextFocus<'a> {
    pub region: Cow<'a, str>,
    pub editor: &'a Editor,
    /// 这一帧的显示映射；与 `FieldView::window` 同一个契约
    pub window: FieldWindow,
}

impl TextFocus<'_> {
    /// caret 在整帧文本区里的位置；路由与选区高亮共用这一份换算
    pub(crate) fn point(&self) -> TextPoint {
        TextPoint {
            region: self.region.clone().into_owned(),
            offset: self.window.display(self.editor.caret()),
        }
    }
}

/// 输入位上的写操作；每个都消费掉触发它的那次按键
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FocusEdit {
    /// 取消选区，caret 留在原处
    CancelSelection,
    /// 清空正文：记一步撤销，不进 kill ring、不写剪贴板
    Clear,
    /// vim 普通/可视模式的裸字符
    #[cfg(feature = "vim")]
    VimKey(KeyEvent),
    /// vim 的 Esc：插入→普通、可视→普通，普通模式有待决命令时只取消
    #[cfg(feature = "vim")]
    VimEscape,
    /// vim 的 `i`：普通模式下进入插入
    #[cfg(feature = "vim")]
    VimInsert,
}

impl FocusEdit {
    /// 落到一个编辑器上；返回是否真改了东西
    pub(crate) fn apply(self, editor: &mut Editor) -> bool {
        match self {
            Self::CancelSelection => {
                let had = editor.selection().is_some();
                if had {
                    editor.clear_selection();
                }
                had
            }
            Self::Clear => {
                let had = !editor.is_empty();
                if had {
                    editor.clear();
                }
                had
            }
            #[cfg(feature = "vim")]
            Self::VimKey(key) => editor.vim_key(key),
            #[cfg(feature = "vim")]
            Self::VimEscape => editor.vim_escape(),
            #[cfg(feature = "vim")]
            Self::VimInsert => editor.vim_insert(),
        }
    }
}

/// 一屏自己的键位回答：这一屏是否在编辑、编辑键位是否归编辑器
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct ViewRoute {
    pub editing: bool,
    pub edit_keys: bool,
}

impl ViewRoute {
    pub(crate) const NONE: Self = Self {
        editing: false,
        edit_keys: false,
    };

    pub(crate) const EDITING: Self = Self {
        editing: true,
        edit_keys: true,
    };
}

/// 屏翻成键位上下文：编辑键位表按它挑
pub(crate) fn context_of(screen: &Screen) -> &'static str {
    match screen {
        Screen::Launchpad => tui_input::LAUNCHPAD,
        Screen::Guide => "guide",
        Screen::Chat(_) => tui_input::CHAT,
        Screen::Sessions => "sessions",
        Screen::Settings => crate::screens::pages::Page::Settings.route(),
        Screen::Providers => "providers",
        Screen::Help => crate::screens::pages::Page::Help.route(),
        Screen::Doctor => crate::screens::pages::Page::Doctor.route(),
        Screen::Files(_) => tui_input::FILES,
        Screen::Trajectory(_) => "trajectory",
    }
}

impl Ui {
    /// 会话窗口只在焦点列是对话列时可见：其余屏与页面列都不画它
    ///
    /// 键盘收在子屏里也照旧：子屏不拥有会话，会话级浮层仍由宿主列回答
    pub(crate) fn popup_host<'a>(&'a self, app: &AppState) -> Option<&'a tui_model::SessionId> {
        let session = self.state.windows.focused_chat()?;
        app.sessions.get(session).map(|_| session)
    }

    /// 焦点列是否正被请求面板占着键盘：面板不在浮层栈里，全局键要单独问它
    pub(crate) fn request_panel_open(&self, app: &AppState) -> bool {
        self.focused_session(app)
            .and_then(|session| self.state.views.chat(session))
            .is_some_and(|view| view.panel.is_some())
    }

    /// 栈顶焦点：`None` 表示键盘归屏自己
    pub(crate) fn focus(&self, app: &AppState) -> Option<&dyn Overlay> {
        let index = self.state.windows.overlay_focus(self.popup_host(app))?;
        self.state
            .windows
            .overlays()
            .get(index)
            .map(|entry| entry.overlay.as_ref())
    }

    /// 当前收键盘的输入位；窗口或页面屏没有输入位时返回 `None`
    pub(crate) fn active_text(&self, app: &AppState) -> Option<TextFocus<'_>> {
        if let Some(overlay) = self.focus(app) {
            let session = self.popup_host(app);
            let entry = session.and_then(|id| app.sessions.get(id));
            let slot = overlay.text_slot(entry)?;
            return match slot {
                // 全屏草稿没有提示符也不裁头，显示偏移就是草稿字节坐标
                TextSlot::Draft => {
                    let session = session?;
                    let view = self.state.views.chat(session)?;
                    Some(TextFocus {
                        region: Cow::Borrowed(OVERLAY_DRAFT_ID),
                        editor: &view.draft,
                        window: mode_tag_window(&view.draft),
                    })
                }
                // 文件选择器按自己的路径位与搜索位回答
                TextSlot::FilePath | TextSlot::FileSearch => {
                    let (region, editor, window) = overlay.text_at(entry, slot)?;
                    Some(TextFocus {
                        region: Cow::Owned(region),
                        editor,
                        window,
                    })
                }
            };
        }
        self.state.views.get(self.focused_view())?.text_focus()
    }

    /// 把一次写操作落到当前输入位；没有输入位或没改到东西时返回 `false`
    ///
    /// 窗口握着键盘时由窗口自己认槽位：`Draft` 槽的编辑器是宿主草稿，随参数带进去，
    /// 宿主不再按槽位分支
    pub(crate) fn edit_focus(&mut self, app: &AppState, edit: FocusEdit) -> bool {
        let Some(index) = self.state.windows.overlay_focus(self.popup_host(app)) else {
            let screen = self.focused_view().clone();
            return self
                .state
                .views
                .get_mut(&screen)
                .is_some_and(|view| view.edit(edit));
        };
        let session = self.popup_host(app).cloned();
        let slot = {
            let entry = session.as_ref().and_then(|id| app.sessions.get(id));
            self.state.windows.overlays()[index]
                .overlay
                .text_slot(entry)
        };
        let Some(slot) = slot else {
            return false;
        };
        let entry = session.as_ref().and_then(|id| app.sessions.get(id));
        let draft = session
            .as_ref()
            .and_then(|id| self.state.views.chat_mut(id))
            .map(|view| &mut view.draft);
        self.state.windows.overlays_mut()[index]
            .overlay
            .edit(entry, slot, draft, edit)
    }

    pub fn route_info(&self, app: &AppState) -> RouteInfo {
        let screen = context_of(self.focused_view());
        // 栈顶窗口握着键盘时先加 OVERLAY 上下文；屏自己的 Tab/Enter 仍在，
        // 窗口没接管的动作照旧落到屏。浮层自报的上下文再压一层，同名键先归它，
        // 宿主屏、EDITOR 与 GLOBAL 只剩没被接管的。输入位与编辑键位都从它的
        // TextSlot 推导
        if let Some(overlay) = self.focus(app) {
            let entry = self.popup_host(app).and_then(|id| app.sessions.get(id));
            let slot = overlay.text_slot(entry);
            let caret = slot.and_then(|_| self.active_text(app).map(|focus| focus.point()));
            let mut overlays = vec![tui_input::OVERLAY];
            if let Some(context) = overlay.keymap_context() {
                overlays.push(context);
            }
            return RouteInfo {
                screen,
                overlays,
                editing: slot.is_some(),
                edit_keys: slot.is_some_and(TextSlot::edit_keys),
                caret,
            };
        }
        // 输入位的 caret 只算一次：路由、点击换算与选区高亮共用同一份归属
        let caret = self.active_text(app).map(|focus| focus.point());
        let route = self
            .state
            .views
            .get(self.focused_view())
            .map_or_else(ViewRoute::default, |view| view.route());
        RouteInfo {
            screen,
            overlays: Vec::new(),
            editing: route.editing,
            edit_keys: route.edit_keys,
            caret,
        }
    }
}

impl Ui {
    /// 选择器打开时的透传滚轮：只有对话屏有可滚的正文
    pub(crate) fn scroll_screen(&mut self, point: tui_input::Point, lines: i32) {
        let Screen::Chat(session) = self.focused_screen().clone() else {
            return;
        };
        let cache = self.renderer.cache();
        if let Some(view) = self.state.views.chat_mut(&session) {
            view.handle_scroll(point, lines, cache);
        }
    }
}

#[cfg(test)]
mod tests {
    use tui_model::{AdapterInfo, CapabilitySet};
    use tui_shell::Shell;

    use super::*;
    use crate::popups::{Ctx, HandleCx, OverlayId, PopupOutcome};

    const TEST_CONTEXT: &str = "test-overlay";

    /// 只回答键位上下文的浮层：不画、不处理、不占文本位
    struct ContextOverlay(Option<&'static str>);

    impl Overlay for ContextOverlay {
        fn kind(&self) -> OverlayId {
            OverlayId::HISTORY
        }

        fn keymap_context(&self) -> Option<&'static str> {
            self.0
        }

        fn handle(&mut self, _cx: &mut HandleCx<'_>, _effect: &crate::Effect) -> PopupOutcome {
            PopupOutcome::default()
        }

        fn render<'a>(
            &'a mut self,
            _cx: &mut Ctx<'_>,
        ) -> Option<(tui_render::Node<'a>, Option<TextPoint>)> {
            None
        }
    }

    fn shell() -> Shell {
        Shell::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            CapabilitySet::new(),
        )
    }

    #[test]
    fn the_top_overlay_appends_its_keymap_context() {
        let shell = shell();
        let mut ui = Ui::new();
        ui.state
            .windows
            .set_global(Box::new(ContextOverlay(Some(TEST_CONTEXT))));
        let info = ui.route_info(&shell.state);
        assert_eq!(info.overlays, vec![tui_input::OVERLAY, TEST_CONTEXT]);
        assert!(!info.editing);
    }

    #[test]
    fn an_overlay_without_a_context_keeps_the_generic_layer() {
        let shell = shell();
        let mut ui = Ui::new();
        ui.state.windows.set_global(Box::new(ContextOverlay(None)));
        let info = ui.route_info(&shell.state);
        assert_eq!(info.overlays, vec![tui_input::OVERLAY]);
    }
}
