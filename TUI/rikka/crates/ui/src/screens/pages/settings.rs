//! 设置页：行清单、选中项与改值

use tui_input::{KeyCode, KeyEvent};
use tui_render::ImageProtocol;
use tui_shell::Action;
use tui_shell::AppState;

use super::{LineKind, PageState};
use crate::i18n::{protocol_key, t};
#[cfg(feature = "media")]
use crate::media::MediaMode;
use crate::{Outcome, UiAction};
use rikka_tui::text;
use rikka_tui::theme::ThemeChoice;

const ROW_THEME: usize = 0;
const ROW_LANGUAGE: usize = 1;
#[cfg(feature = "media")]
const ROW_MEDIA: usize = 2;
#[cfg(feature = "media")]
const ROW_NOTIFICATIONS: usize = 3;
#[cfg(not(feature = "media"))]
const ROW_NOTIFICATIONS: usize = 2;
const ROW_RCIP_BRIEF: usize = ROW_NOTIFICATIONS + 1;
const ROW_TIME_CONTEXT: usize = ROW_RCIP_BRIEF + 1;
const ROW_MOUSE: usize = ROW_TIME_CONTEXT + 1;
const SETTINGS_ROWS: usize = ROW_MOUSE + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LanguageChoice {
    Auto,
    ZhCn,
    EnUs,
}

impl LanguageChoice {
    const ALL: [Self; 3] = [Self::Auto, Self::ZhCn, Self::EnUs];

    fn cycle(self, forward: bool) -> Self {
        cycle(&Self::ALL, self, forward)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Auto => t("settings.language_auto"),
            Self::ZhCn => "zh-CN",
            Self::EnUs => "en-US",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotificationChoice {
    Off,
    On,
}

impl NotificationChoice {
    const ALL: [Self; 2] = [Self::Off, Self::On];

    fn cycle(self, forward: bool) -> Self {
        cycle(&Self::ALL, self, forward)
    }

    fn label(self) -> &'static str {
        match self {
            Self::Off => t("settings.notifications_off"),
            Self::On => t("settings.notifications_on"),
        }
    }
}

fn cycle<T: Copy + PartialEq>(values: &[T], current: T, forward: bool) -> T {
    let index = values
        .iter()
        .position(|value| *value == current)
        .unwrap_or(0);
    let next = if forward {
        (index + 1) % values.len()
    } else {
        (index + values.len() - 1) % values.len()
    };
    values[next]
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsView {
    pub theme: String,
    pub language: LanguageChoice,
    #[cfg(feature = "media")]
    pub media: MediaMode,
    pub notifications: NotificationChoice,
    pub mouse: bool,
    pub rcip_brief: bool,
    pub time_context: bool,
    pub adapter_command: Option<String>,
    pub config_path: String,
}

impl Default for SettingsView {
    fn default() -> Self {
        Self {
            theme: "purple".to_owned(),
            language: LanguageChoice::Auto,
            #[cfg(feature = "media")]
            media: MediaMode::Auto,
            notifications: NotificationChoice::On,
            mouse: true,
            rcip_brief: false,
            time_context: false,
            adapter_command: None,
            config_path: String::new(),
        }
    }
}

#[derive(Default)]
pub struct SettingsState {
    pub page: PageState,
    pub view: SettingsView,
    pub selected: usize,
}

pub struct SettingsLines {
    pub lines: Vec<(String, LineKind)>,
    pub hits: Vec<(u32, usize)>,
}

pub fn settings_lines(
    app: &AppState,
    state: &SettingsState,
    protocol: ImageProtocol,
    catalog: &[ThemeChoice],
) -> SettingsLines {
    let mut lines = Vec::new();
    let mut hits = Vec::new();
    let selected = state.selected.min(SETTINGS_ROWS.saturating_sub(1));
    let view = &state.view;

    lines.push((t("settings.appearance").to_owned(), LineKind::Section));
    push_settings_row(
        &mut lines,
        &mut hits,
        t("settings.row_theme"),
        &theme_label(&view.theme, catalog),
        ROW_THEME,
        selected,
    );
    push_settings_row(
        &mut lines,
        &mut hits,
        t("settings.row_language"),
        view.language.label(),
        ROW_LANGUAGE,
        selected,
    );
    #[cfg(feature = "media")]
    push_settings_row(
        &mut lines,
        &mut hits,
        t("settings.row_media"),
        t(view.media.key()),
        ROW_MEDIA,
        selected,
    );
    push_settings_row(
        &mut lines,
        &mut hits,
        t("settings.row_notifications"),
        view.notifications.label(),
        ROW_NOTIFICATIONS,
        selected,
    );
    lines.push((String::new(), LineKind::Dim));

    lines.push((t("settings.injection").to_owned(), LineKind::Section));
    push_settings_row(
        &mut lines,
        &mut hits,
        t("settings.row_rcip_brief"),
        on_off(view.rcip_brief),
        ROW_RCIP_BRIEF,
        selected,
    );
    push_settings_row(
        &mut lines,
        &mut hits,
        t("settings.row_time_context"),
        on_off(view.time_context),
        ROW_TIME_CONTEXT,
        selected,
    );
    lines.push((String::new(), LineKind::Dim));

    lines.push((t("settings.display").to_owned(), LineKind::Section));
    push_settings_row(
        &mut lines,
        &mut hits,
        t("settings.row_mouse"),
        on_off(view.mouse),
        ROW_MOUSE,
        selected,
    );
    lines.push((String::new(), LineKind::Dim));

    lines.push((t("settings.adapter").to_owned(), LineKind::Section));
    lines.push((
        format!(
            "  {}  {}",
            t("settings.row_command"),
            view.adapter_command.as_deref().unwrap_or("—")
        ),
        LineKind::Dim,
    ));
    lines.push((
        format!(
            "  {}  {} · protocol 2.0 · {}",
            t("settings.row_protocol"),
            app.adapter.name,
            t(protocol_key(protocol))
        ),
        LineKind::Dim,
    ));
    lines.push((String::new(), LineKind::Dim));

    lines.push((t("settings.about").to_owned(), LineKind::Section));
    lines.push((
        format!(
            "  {}  agent-tui {} · L7",
            t("settings.row_version"),
            env!("CARGO_PKG_VERSION")
        ),
        LineKind::Dim,
    ));
    lines.push((
        format!(
            "  {}  {}",
            t("settings.row_config"),
            text::truncate(&view.config_path, 80)
        ),
        LineKind::Dim,
    ));

    SettingsLines { lines, hits }
}

fn on_off(value: bool) -> &'static str {
    if value {
        t("settings.on")
    } else {
        t("settings.off")
    }
}

fn push_settings_row(
    lines: &mut Vec<(String, LineKind)>,
    hits: &mut Vec<(u32, usize)>,
    label: &str,
    value: &str,
    row: usize,
    selected: usize,
) {
    let marker = if row == selected { "› " } else { "  " };
    let kind = if row == selected {
        LineKind::Selected
    } else {
        LineKind::Body
    };
    hits.push((lines.len() as u32, row));
    lines.push((format!("{marker}{label}  {value}"), kind));
}

pub fn theme_label(name: &str, catalog: &[ThemeChoice]) -> String {
    if let Some(choice) = catalog.iter().find(|choice| choice.name == name)
        && let Some(display_name) = &choice.display_name
    {
        return display_name.clone();
    }
    match name {
        "light" => t("theme.light").to_owned(),
        "purple" => t("theme.purple").to_owned(),
        "dark" => t("theme.dark").to_owned(),
        other => other.to_owned(),
    }
}

pub fn handle_settings(
    state: &mut SettingsState,
    app: &AppState,
    effects: &[crate::Effect],
    protocol: ImageProtocol,
    catalog: &[ThemeChoice],
) -> Outcome {
    let mut outcome = Outcome::default();
    state.selected = state.selected.min(SETTINGS_ROWS.saturating_sub(1));
    for effect in effects {
        match effect {
            crate::Effect::Action(Action::Escape) => {
                outcome.back();
            }
            crate::Effect::Action(Action::SendPrompt) => {
                change_setting(state, catalog, true, &mut outcome);
            }
            crate::Effect::Action(Action::ScrollUp) => {
                scroll_settings(state, app, protocol, catalog, -1)
            }
            crate::Effect::Action(Action::ScrollDown) => {
                scroll_settings(state, app, protocol, catalog, 1)
            }
            crate::Effect::Action(Action::PageUp) => scroll_settings(
                state,
                app,
                protocol,
                catalog,
                -i32::from(state.page.last_viewport.max(1)),
            ),
            crate::Effect::Action(Action::PageDown) => scroll_settings(
                state,
                app,
                protocol,
                catalog,
                i32::from(state.page.last_viewport.max(1)),
            ),
            crate::Effect::Action(_) => {}
            crate::Effect::Hit { id, .. } => {
                if id == super::BACK_HIT {
                    outcome.back();
                } else if let Some(row) = settings_row(id) {
                    state.selected = row;
                    change_setting(state, catalog, true, &mut outcome);
                }
            }
            crate::Effect::Hover(Some(id)) => {
                if let Some(row) = settings_row(id)
                    && state.selected != row
                {
                    state.selected = row;
                }
            }
            crate::Effect::Key(key) => {
                handle_settings_key(state, app, protocol, catalog, *key, &mut outcome)
            }
            crate::Effect::Scroll { lines, .. } => {
                scroll_settings(state, app, protocol, catalog, *lines)
            }
            crate::Effect::Paste(_)
            | crate::Effect::Caret { .. }
            | crate::Effect::CopyText(_)
            | crate::Effect::CopyFocus
            | crate::Effect::SelectionChanged
            | crate::Effect::CopyRefused(_)
            | crate::Effect::ControlC
            | crate::Effect::Mouse(_)
            | crate::Effect::Press { .. }
            | crate::Effect::Drag { .. }
            | crate::Effect::SelectionDrag { .. }
            | crate::Effect::Hover(None)
            | crate::Effect::Focus(_)
            | crate::Effect::Resize { .. }
            | crate::Effect::DragOver { .. }
            | crate::Effect::Drop { .. }
            | crate::Effect::DragCancel => {}
        }
    }
    outcome
}

fn handle_settings_key(
    state: &mut SettingsState,
    app: &AppState,
    protocol: ImageProtocol,
    catalog: &[ThemeChoice],
    key: KeyEvent,
    outcome: &mut Outcome,
) {
    if crate::global_navigation(key, outcome) {
        return;
    }
    match key.code {
        KeyCode::Up => {
            state.selected = state.selected.saturating_sub(1);
            ensure_settings_visible(state, app, protocol, catalog);
        }
        KeyCode::Down => {
            state.selected = (state.selected + 1).min(SETTINGS_ROWS.saturating_sub(1));
            ensure_settings_visible(state, app, protocol, catalog);
        }
        KeyCode::Left => change_setting(state, catalog, false, outcome),
        KeyCode::Right | KeyCode::Enter => change_setting(state, catalog, true, outcome),
        KeyCode::Esc => outcome.back(),
        _ => {}
    }
}

fn change_setting(
    state: &mut SettingsState,
    catalog: &[ThemeChoice],
    forward: bool,
    outcome: &mut Outcome,
) {
    match state.selected {
        ROW_THEME => {
            if catalog.is_empty() {
                return;
            }
            let index = catalog
                .iter()
                .position(|choice| choice.name == state.view.theme)
                .unwrap_or(0);
            let next = if forward {
                (index + 1) % catalog.len()
            } else {
                (index + catalog.len() - 1) % catalog.len()
            };
            let name = catalog[next].name.clone();
            if state.view.theme != name {
                state.view.theme = name.clone();
                outcome.actions.push(UiAction::SetTheme { name });
            }
        }
        ROW_LANGUAGE => {
            let next = state.view.language.cycle(forward);
            if state.view.language != next {
                state.view.language = next;
                outcome
                    .actions
                    .push(UiAction::SetLanguage { language: next });
            }
        }
        #[cfg(feature = "media")]
        ROW_MEDIA => {
            let next = if forward {
                state.view.media.next()
            } else {
                state.view.media.prev()
            };
            if state.view.media != next {
                state.view.media = next;
                outcome.actions.push(UiAction::SetMediaMode { mode: next });
            }
        }
        ROW_NOTIFICATIONS => {
            let next = state.view.notifications.cycle(forward);
            if state.view.notifications != next {
                state.view.notifications = next;
                outcome
                    .actions
                    .push(UiAction::SetNotifications { policy: next });
            }
        }
        ROW_RCIP_BRIEF => {
            state.view.rcip_brief = !state.view.rcip_brief;
            outcome.actions.push(UiAction::SetRcipBrief {
                enabled: state.view.rcip_brief,
            });
        }
        ROW_TIME_CONTEXT => {
            state.view.time_context = !state.view.time_context;
            outcome.actions.push(UiAction::SetTimeContext {
                enabled: state.view.time_context,
            });
        }
        ROW_MOUSE => {
            state.view.mouse = !state.view.mouse;
            outcome.actions.push(UiAction::SetMouse {
                enabled: state.view.mouse,
            });
        }
        _ => {}
    }
}

fn scroll_settings(
    state: &mut SettingsState,
    app: &AppState,
    protocol: ImageProtocol,
    catalog: &[ThemeChoice],
    delta: i32,
) {
    let total = u32::try_from(settings_lines(app, state, protocol, catalog).lines.len())
        .unwrap_or(u32::MAX);
    let viewport = u32::from(state.page.last_viewport.max(1));
    let max = total.saturating_sub(viewport);
    state.page.offset = if delta < 0 {
        state.page.offset.saturating_sub(delta.unsigned_abs())
    } else {
        state.page.offset.saturating_add(delta as u32)
    }
    .min(max);
}

fn ensure_settings_visible(
    state: &mut SettingsState,
    app: &AppState,
    protocol: ImageProtocol,
    catalog: &[ThemeChoice],
) {
    let rendered = settings_lines(app, state, protocol, catalog);
    let Some((line, _)) = rendered.hits.iter().find(|(_, row)| *row == state.selected) else {
        return;
    };
    let line = *line;
    let viewport = u32::from(state.page.last_viewport.max(1));
    if line < state.page.offset {
        state.page.offset = line;
    } else if line >= state.page.offset + viewport {
        state.page.offset = line + 1 - viewport;
    }
}

fn settings_row(id: &str) -> Option<usize> {
    id.strip_prefix("settings:")?
        .parse::<usize>()
        .ok()
        .filter(|row| *row < SETTINGS_ROWS)
}
