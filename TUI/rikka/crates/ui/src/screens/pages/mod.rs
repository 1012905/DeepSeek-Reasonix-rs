//! 设置、帮助与诊断：只读页面，单栏滚动

mod body;
mod doctor;
mod help;
mod input;
mod settings;
mod view;

pub use input::handle;
pub use settings::{
    LanguageChoice, NotificationChoice, SettingsState, SettingsView, handle_settings,
    settings_lines,
};

use tui_input::{Chord, KeyCode, KeyEvent, Keymap, Modifiers};
use tui_render::{Rect, TextCache};
use tui_shell::{AppState, SessionEntry};

use crate::KernelEntry;
use crate::Outcome;
use crate::focus::{FocusEdit, ViewRoute};
use crate::i18n::t;
use crate::view::{Cx, Surface, View};
use tui_shell::Action;

/// 底栏返回按钮的命中 id；三屏共用一处，换屏前不会串亮
const BACK_HIT: &str = "hint:page:back";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Page {
    Settings,
    Help,
    Doctor,
}

impl Page {
    /// 路由名：`RouteInfo.screen` 用它把键位上下文交给输入层
    pub const fn route(self) -> &'static str {
        match self {
            Self::Settings => "settings",
            Self::Help => "help",
            Self::Doctor => "doctor",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Settings => t("settings.title"),
            Self::Help => t("help.title"),
            Self::Doctor => t("doctor.title"),
        }
    }
}

#[derive(Default)]
pub struct PageState {
    pub offset: u32,
    pub last_viewport: u16,
}

/// 一页的视图：设置屏带自己的一份选中与配置快照，帮助/诊断只有滚动位置
pub(crate) struct PageView {
    pub page: Page,
    pub settings: SettingsState,
    pub state: PageState,
}

impl PageView {
    pub(crate) fn new(page: Page) -> Self {
        Self {
            page,
            settings: SettingsState::default(),
            state: PageState::default(),
        }
    }

    pub(crate) fn state_mut(&mut self) -> &mut PageState {
        if self.page == Page::Settings {
            &mut self.settings.page
        } else {
            &mut self.state
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Section,
    Body,
    Dim,
    Good,
    Warn,
    Bad,
    Selected,
}

pub fn lines(
    app: &AppState,
    kind: Page,
    keymap: &Keymap<Action>,
    session: Option<&SessionEntry>,
    kernels: &[KernelEntry],
) -> Vec<(String, LineKind)> {
    match kind {
        Page::Settings => Vec::new(),
        Page::Help => help::help_lines(app, keymap, session, kernels),
        Page::Doctor => doctor::doctor_lines(app),
    }
}

impl View for PageView {
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, _cache: &mut TextCache) -> Outcome {
        let session = cx
            .owner
            .as_ref()
            .and_then(|session| cx.app.sessions.get(session));
        if self.page == Page::Settings {
            handle_settings(
                &mut self.settings,
                cx.app,
                std::slice::from_ref(msg),
                cx.protocol,
                cx.theme_catalog,
            )
        } else {
            let page = self.page;
            handle(
                self.state_mut(),
                cx.app,
                page,
                std::slice::from_ref(msg),
                cx.keymap,
                session,
                cx.kernels,
            )
        }
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface {
        view::render_page(self, cx, area, cache)
    }

    fn edit(&mut self, _edit: FocusEdit) -> bool {
        false
    }

    fn route(&self) -> ViewRoute {
        ViewRoute::NONE
    }

    fn claims(&self, _app: &tui_shell::AppState, key: KeyEvent) -> bool {
        claims(self.page, key)
    }

    fn shortcuts(&self, _app: &tui_shell::AppState) -> Vec<crate::shortcuts::Entry> {
        sheet_entries(self.page)
    }
}

/// 这个键是不是本页的语义动作键：速查面板与同源断言问它，分派仍走 `handle`
fn claims(page: Page, key: KeyEvent) -> bool {
    if key.modifiers.ctrl || key.modifiers.alt {
        return false;
    }
    match page {
        // 设置页的上下是选项移动，左右与 Enter 改值
        Page::Settings => matches!(
            key.code,
            KeyCode::Up
                | KeyCode::Down
                | KeyCode::Left
                | KeyCode::Right
                | KeyCode::Enter
                | KeyCode::Esc
        ),
        Page::Help | Page::Doctor => {
            matches!(key.code, KeyCode::Up | KeyCode::Down | KeyCode::Esc)
        }
    }
}

/// 面板里的条目：条件与 `claims` 一一对应
fn sheet_entries(page: Page) -> Vec<crate::shortcuts::Entry> {
    use crate::shortcuts::Entry;
    let vertical = vec![
        Chord::new(KeyCode::Up, Modifiers::NONE),
        Chord::new(KeyCode::Down, Modifiers::NONE),
    ];
    let mut entries = vec![Entry::new(
        vertical,
        match page {
            Page::Settings => t("shortcut.move").to_owned(),
            Page::Help | Page::Doctor => t("shortcut.scroll").to_owned(),
        },
    )];
    if page == Page::Settings {
        entries.push(Entry::new(
            vec![
                Chord::new(KeyCode::Left, Modifiers::NONE),
                Chord::new(KeyCode::Right, Modifiers::NONE),
                Chord::new(KeyCode::Enter, Modifiers::NONE),
            ],
            t("shortcut.change_value").to_owned(),
        ));
    }
    entries.push(Entry::key(KeyCode::Esc, t("shortcut.back").to_owned()));
    entries
}
