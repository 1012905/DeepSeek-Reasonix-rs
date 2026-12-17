//! 快捷键速查的数据通路：把当前上下文翻成分组清单
//!
//! Action 类来自 keymap（可配置、可枚举）；浮层与屏自己的裸键由各自的
//! `shortcuts` 声明；编辑键按 `EditCommand` 归类，只在有输入位时出现。分组
//! 顺序固定：浮层 → 当前屏 → 编辑 → 窗口 → 全局；先出现的组占用过的 chord
//! 不再在后面的组里重复

use tui_input::{Chord, EditCommand, FILES, GLOBAL, KeyCode, Keymap, KillTarget, Motion};
use tui_shell::{Action, AppState, SessionEntry, action_available};

use crate::command::{NAV_SESSIONS, NAV_SETTINGS};
use crate::dispatch::{PANE_CLOSE, PANE_LEFT, PANE_NARROW, PANE_NEW, PANE_RIGHT, PANE_WIDEN};
use crate::t;
use crate::view::View;

/// 一条快捷键：显示用的键位文本、生成它的 chord 与动作名
///
/// `chords` 供跨组去重与断言；纯说明项没有 chord，也不参与去重
pub(crate) struct Entry {
    pub keys: String,
    pub chords: Vec<Chord>,
    pub label: String,
}

impl Entry {
    pub(crate) fn new(chords: Vec<Chord>, label: String) -> Self {
        // 同一组键的两种终端编码可能落到同一个显示名，文本去重
        let mut kept: Vec<Chord> = Vec::new();
        for chord in chords {
            if !kept.contains(&chord) {
                kept.push(chord);
            }
        }
        Self {
            keys: key_text(&kept),
            chords: kept,
            label,
        }
    }

    /// 把同类条目的键并进来：`←` 与 `→` 在面板上合成一条「逐字移动」
    fn absorb(&mut self, chords: Vec<Chord>) {
        let mut all = std::mem::take(&mut self.chords);
        all.extend(chords);
        *self = Self::new(all, self.label.clone());
    }

    /// 裸键：屏自己的按键没有修饰位
    pub(crate) fn key(code: KeyCode, label: String) -> Self {
        Self::new(vec![Chord::new(code, tui_input::Modifiers::NONE)], label)
    }

    /// 带修饰位的单键：`Ctrl+L` 这类由浮层自己认的键
    pub(crate) fn chord(chord: Chord, label: String) -> Self {
        Self::new(vec![chord], label)
    }

    fn without(&self, used: &[Chord]) -> Option<Self> {
        // 纯说明项没有 chord，永远留在组里
        if self.chords.is_empty() {
            return Some(Self {
                keys: self.keys.clone(),
                chords: Vec::new(),
                label: self.label.clone(),
            });
        }
        let chords: Vec<Chord> = self
            .chords
            .iter()
            .copied()
            .filter(|chord| !used.contains(chord))
            .collect();
        // 一个都没被占：键位文案原样保留，不因去重重排
        if chords.len() == self.chords.len() {
            return Some(Self {
                keys: self.keys.clone(),
                chords,
                label: self.label.clone(),
            });
        }
        (!chords.is_empty()).then(|| Self::new(chords, self.label.clone()))
    }
}

/// 键位的显示文本：同修饰位的多键压成一段，`Alt+Left/Right` 比
/// `Alt+Left / Alt+Right` 省一半，双栏才排得开
fn key_text(chords: &[Chord]) -> String {
    let texts: Vec<String> = chords.iter().map(Chord::to_string).collect();
    let mut shown: Vec<String> = Vec::new();
    for text in &texts {
        // 同一组键的两种终端编码落到同一个显示名，只留一个
        if !shown.contains(text) {
            shown.push(text.clone());
        }
    }
    let prefix = modifier_prefix(&shown[0]);
    let shared = shown.len() > 1
        && !prefix.is_empty()
        && shown.iter().all(|text| modifier_prefix(text) == prefix);
    if shared {
        let keys: Vec<&str> = shown.iter().map(|text| &text[prefix.len()..]).collect();
        // 单字符键压成 `Alt+,/.` 反而难读，留回 `Alt+, / Alt+.`
        if keys.iter().all(|key| key.chars().count() > 1) {
            return format!("{prefix}{}", keys.join("/"));
        }
    }
    shown.join(" / ")
}

/// 显示文本里的修饰位前缀：`Ctrl+Alt+Shift+` 这一截，没有修饰位就是空串
fn modifier_prefix(text: &str) -> &str {
    let mut at = 0;
    for part in ["Ctrl+", "Alt+", "Shift+"] {
        if text[at..].starts_with(part) {
            at += part.len();
        }
    }
    &text[..at]
}

/// 纯说明项：没有键位，只留一句「输入即搜索」这类补充
///
/// 不参与组间去重（没有 chord），跟着所在组走
pub(crate) fn note(label: String) -> Entry {
    Entry {
        keys: String::new(),
        chords: Vec::new(),
        label,
    }
}

/// 栈顶浮层与它的宿主会话：请求面板要靠会话分辨表单态与选项态
#[derive(Clone, Copy)]
pub(crate) struct OverlayCx<'a> {
    pub overlay: &'a dyn crate::popups::Overlay,
    pub session: Option<&'a SessionEntry>,
}

/// 一次速查的上下文：屏、浮层，以及这一帧键位是否落在输入位上
pub(crate) struct SheetCx<'a> {
    pub context: &'static str,
    pub view: Option<&'a dyn View>,
    pub overlay: Option<OverlayCx<'a>>,
    /// 输入位握着键盘：编辑组据此出现
    pub edit_keys: bool,
}

/// 一组键位：标题进面板，条目按声明顺序
pub(crate) struct Group {
    pub title: String,
    pub entries: Vec<Entry>,
}

/// 按下 F1 那一刻的完整内容
pub(crate) struct Sheet {
    pub groups: Vec<Group>,
}

/// `cx.context` 是当前屏的键位上下文，`cx.view` 是它的视图；两者一起决定屏组。
/// 浮层先于屏占 chord，正在用的键永远排在最前
pub(crate) fn sheet(app: &AppState, keymap: &Keymap<Action>, cx: SheetCx<'_>) -> Sheet {
    let mut groups = Vec::new();
    let mut used: Vec<Chord> = Vec::new();

    if let Some(overlay) = cx.overlay {
        let group = overlay_group(app, keymap, overlay, &used);
        push_group(&mut groups, &mut used, group);
    }
    let screen = screen_group(app, keymap, cx.context, cx.view, &used);
    push_group(&mut groups, &mut used, screen);
    if cx.edit_keys {
        let edit = edit_group(app, keymap, &used);
        push_group(&mut groups, &mut used, edit);
    }
    push_group(&mut groups, &mut used, window_group());
    let global = global_group(app, keymap, &used, cx.context);
    push_group(&mut groups, &mut used, global);
    Sheet { groups }
}

/// 空组不进面板；进了就把它用掉的 chord 记下来给后面的组避让
fn push_group(groups: &mut Vec<Group>, used: &mut Vec<Chord>, group: Group) {
    if group.entries.is_empty() {
        return;
    }
    used.extend(
        group
            .entries
            .iter()
            .flat_map(|entry| entry.chords.iter().copied()),
    );
    groups.push(group);
}

/// 栈顶浮层：它自报的 keymap 上下文先收绑定，再补自己声明的裸键
///
/// 同源检查与屏组同一条规矩：只查手写条目，keymap 条目由路由保证
fn overlay_group(
    app: &AppState,
    keymap: &Keymap<Action>,
    cx: OverlayCx<'_>,
    used: &[Chord],
) -> Group {
    let mut entries = cx
        .overlay
        .keymap_context()
        .map(|context| bound_entries(app, keymap, context, used))
        .unwrap_or_default();
    let own = cx.overlay.shortcuts(cx.session);
    debug_assert!(
        own.iter()
            .flat_map(|entry| entry.chords.iter())
            .all(|chord| cx.overlay.claims(tui_input::KeyEvent {
                code: chord.code(),
                modifiers: chord.modifiers(),
            })),
        "shortcut sheet lists a key its overlay does not claim"
    );
    // 手写条目让开 keymap 已经收走的 chord
    let mut occupied = used.to_vec();
    occupied.extend(
        entries
            .iter()
            .flat_map(|entry| entry.chords.iter().copied()),
    );
    entries.extend(own.iter().filter_map(|entry| entry.without(&occupied)));
    Group {
        title: t("shortcuts.group.overlay").to_owned(),
        entries,
    }
}

/// 当前屏：keymap 里这一屏的绑定，加上视图声明的裸键
fn screen_group(
    app: &AppState,
    keymap: &Keymap<Action>,
    context: &'static str,
    view: Option<&dyn View>,
    used: &[Chord],
) -> Group {
    // 全局层自己不再算「当前屏」：否则屏组会把全局键全占掉
    let mut entries = if context == GLOBAL {
        Vec::new()
    } else {
        bound_entries(app, keymap, context, used)
    };
    if let Some(view) = view {
        let own = view.shortcuts(app);
        // 同源：视图列出来的每个键，它的 `claims` 必须认；debug 构建里按一次 F1 就查
        debug_assert!(
            own.iter()
                .flat_map(|entry| entry.chords.iter())
                .all(|chord| view.claims(
                    app,
                    tui_input::KeyEvent {
                        code: chord.code(),
                        modifiers: chord.modifiers(),
                    }
                )),
            "shortcut sheet lists a key its view does not claim"
        );
        entries.extend(own.iter().filter_map(|entry| entry.without(used)));
    }
    Group {
        title: t("shortcuts.group.screen").to_owned(),
        entries,
    }
}

/// 编辑：keymap 里全部 `Action::Edit` 绑定，按语义归类
///
/// 同一个动作的多个 chord 合成一条，不同动作归到同一类（`←` 与 `→` 都是
/// 「逐字移动」）也合成一条——速查要密度，方向由键名自己说
fn edit_group(app: &AppState, keymap: &Keymap<Action>, used: &[Chord]) -> Group {
    let mut entries: Vec<Entry> = Vec::new();
    let mut seen: Vec<&Action> = Vec::new();
    for binding in keymap.iter() {
        let Action::Edit(command) = &binding.action else {
            continue;
        };
        if seen.contains(&&binding.action) {
            continue;
        }
        seen.push(&binding.action);
        if !action_available(&app.resolved, &binding.action) {
            continue;
        }
        // 只收还在自己上下文里生效的绑定：被同 chord 的别的动作压住的不算
        let chords: Vec<Chord> = keymap
            .chords_for(&binding.action)
            .into_iter()
            .filter(|chord| keymap.resolve(&[binding.context], *chord) == Some(&binding.action))
            .filter(|chord| !used.contains(chord))
            .collect();
        if chords.is_empty() {
            continue;
        }
        let label = edit_label(command);
        match entries.iter_mut().find(|entry| entry.label == label) {
            Some(entry) => entry.absorb(chords),
            None => entries.push(Entry::new(chords, label)),
        }
    }
    Group {
        title: t("shortcuts.group.edit").to_owned(),
        entries,
    }
}

/// 编辑命令到文案：移动按「字/词/行/两端」+ 是否扩选归类，同类共用一条
fn edit_label(command: &EditCommand) -> String {
    let key = match command {
        EditCommand::Insert(_) => "edit.insert",
        EditCommand::Newline => "edit.newline",
        EditCommand::Backspace => "edit.backspace",
        EditCommand::Delete => "edit.delete",
        EditCommand::Kill(KillTarget::Selection) => "edit.kill_selection",
        EditCommand::Kill(KillTarget::ToLineEnd) => "edit.kill_line_end",
        EditCommand::Kill(KillTarget::ToLineStart) => "edit.kill_line_start",
        EditCommand::Kill(KillTarget::WordBefore) => "edit.kill_word",
        EditCommand::Yank => "edit.yank",
        EditCommand::SelectAll => "edit.select_all",
        EditCommand::ClearSelection => "edit.clear_selection",
        EditCommand::Undo => "edit.undo",
        EditCommand::Redo => "edit.redo",
        EditCommand::ToggleReplace => "edit.toggle_replace",
        EditCommand::Move { motion, extend } => match (motion, extend) {
            (Motion::GraphemeBack | Motion::GraphemeForward, false) => "edit.move_grapheme",
            (Motion::WordBack | Motion::WordForward, false) => "edit.move_word",
            (Motion::VisualUp | Motion::VisualDown, false) => "edit.move_line",
            (Motion::LineStart | Motion::LineEnd, false) => "edit.move_line_edge",
            (Motion::DocStart | Motion::DocEnd, false) => "edit.move_doc_edge",
            (Motion::GraphemeBack | Motion::GraphemeForward, true) => "edit.extend_grapheme",
            (Motion::WordBack | Motion::WordForward, true) => "edit.extend_word",
            (Motion::VisualUp | Motion::VisualDown, true) => "edit.extend_line",
            (Motion::LineStart | Motion::LineEnd, true) => "edit.extend_line_edge",
            (Motion::DocStart | Motion::DocEnd, true) => "edit.extend_doc_edge",
        },
    };
    t(key).to_owned()
}

/// 列容器：分派在 `pane_key`，键位常量与这里共用
fn window_group() -> Group {
    Group {
        title: t("shortcuts.group.window").to_owned(),
        entries: vec![
            Entry::new(
                vec![PANE_LEFT, PANE_RIGHT],
                t("shortcuts.window_switch").to_owned(),
            ),
            Entry::new(vec![PANE_NEW], t("shortcuts.window_new").to_owned()),
            Entry::new(vec![PANE_CLOSE], t("shortcuts.window_close").to_owned()),
            Entry::new(
                vec![PANE_NARROW, PANE_WIDEN],
                t("shortcuts.window_resize").to_owned(),
            ),
        ],
    }
}

/// 全局：GLOBAL 里能解析到自己的绑定，加上两条走 `global_navigation` 的导航键
fn global_group(
    app: &AppState,
    keymap: &Keymap<Action>,
    used: &[Chord],
    context: &'static str,
) -> Group {
    let mut entries = vec![
        Entry::new(vec![NAV_SESSIONS], t("shortcuts.nav_sessions").to_owned()),
        Entry::new(vec![NAV_SETTINGS], t("shortcuts.nav_settings").to_owned()),
    ];
    // 文件树不接置顶/置底（`ScrollTop`/`ScrollBottom` 落到屏里被忽略），
    // 速查就不列这两条；别的屏照常
    entries.extend(bound_entries_where(app, keymap, GLOBAL, used, |action| {
        context != FILES || !matches!(action, Action::ScrollTop | Action::ScrollBottom)
    }));
    entries.retain(|entry| entry.without(used).is_some());
    Group {
        title: t("shortcuts.group.global").to_owned(),
        entries: entries
            .iter()
            .filter_map(|entry| entry.without(used))
            .collect(),
    }
}

/// 某个上下文里能解析到自己的绑定：同动作去重、跳过编辑键、能力位不够的不出现
fn bound_entries(
    app: &AppState,
    keymap: &Keymap<Action>,
    context: &'static str,
    used: &[Chord],
) -> Vec<Entry> {
    bound_entries_where(app, keymap, context, used, |_| true)
}

/// 同上，`keep` 再按当前屏筛一层：全局组里只对部分屏有意义的键不进速查
fn bound_entries_where(
    app: &AppState,
    keymap: &Keymap<Action>,
    context: &'static str,
    used: &[Chord],
    keep: impl Fn(&Action) -> bool,
) -> Vec<Entry> {
    let mut entries = Vec::new();
    let mut seen: Vec<&Action> = Vec::new();
    for action in keymap
        .iter()
        .filter(|binding| binding.context == context)
        .map(|binding| &binding.action)
    {
        // 编辑键单列一组，属于后续阶段；同一动作只出一条
        if matches!(action, Action::Edit(_)) || !keep(action) || seen.contains(&action) {
            continue;
        }
        seen.push(action);
        if !action_available(&app.resolved, action) {
            continue;
        }
        let chords: Vec<Chord> = keymap
            .chords_for(action)
            .into_iter()
            .filter(|chord| keymap.resolve(&[context], *chord) == Some(action))
            .collect();
        if chords.is_empty() {
            continue;
        }
        if let Some(entry) = Entry::new(chords, action_label(action)).without(used) {
            entries.push(entry);
        }
    }
    entries
}

fn action_label(action: &Action) -> String {
    // 编辑动作没有单一文案：同一个 `Action::Edit` 覆盖十来种语义
    if let Action::Edit(command) = action {
        return edit_label(command);
    }
    t(action_key(action)).to_owned()
}

/// 动作到文案的穷举映射：新动作漏了文案，编译就会报错
fn action_key(action: &Action) -> &'static str {
    match action {
        Action::SendPrompt => "action.send_prompt",
        Action::PasteImage => "action.paste_image",
        Action::QueueFollowUp => "action.queue_follow_up",
        Action::InterruptAndSend => "action.interrupt_and_send",
        Action::Escape => "action.escape",
        Action::NewSession => "action.new_session",
        Action::SwitchSession(_) => "action.switch_session",
        Action::OpenRequest(_) => "action.open_request",
        Action::OpenModel => "action.open_model",
        Action::OpenAgents => "action.open_agents",
        Action::OpenPermission => "action.open_permission",
        Action::OpenEffort => "action.open_effort",
        Action::CycleAgent => "action.cycle_agent",
        Action::OpenSettings => "action.open_settings",
        Action::Quit => "action.quit",
        Action::ScrollUp => "action.scroll_up",
        Action::ScrollDown => "action.scroll_down",
        Action::PageUp => "action.page_up",
        Action::PageDown => "action.page_down",
        Action::ScrollTop => "action.scroll_top",
        Action::ScrollBottom => "action.scroll_bottom",
        Action::Edit(_) => "action.edit",
        Action::ToggleVim => "action.toggle_vim",
        Action::OpenHistory => "action.open_history",
        Action::OpenExternalEditor => "action.open_external_editor",
        Action::ExpandDraft => "action.expand_draft",
        Action::ToggleTranscript => "action.toggle_transcript",
        Action::OpenTrajectory => "action.open_trajectory",
        Action::OpenShortcuts => "action.open_shortcuts",
        Action::OpenDashboard => "action.open_dashboard",
        Action::OpenContextPanel => "action.open_context_panel",
        Action::ToggleSidePanel => "action.toggle_side_panel",
        Action::FilesRefresh => "action.files_refresh",
        Action::FilesToggleHidden => "action.files_toggle_hidden",
        Action::FilesToggleChanged => "action.files_toggle_changed",
        Action::FilesOpen => "action.files_open",
        Action::FilesReveal => "action.files_reveal",
        #[cfg(feature = "media")]
        Action::CycleMediaMode => "action.cycle_media_mode",
        Action::Confirm => "action.confirm",
        Action::Dismiss => "action.dismiss",
        Action::FocusNext => "action.focus_next",
        Action::FocusPrev => "action.focus_prev",
    }
}

/// 面板放不下时的兜底行；条目本身改用滚动，这里只剩窄屏提示
pub(crate) fn too_small() -> String {
    t("shortcuts.too_small").to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tui_input::{KeyCode, Modifiers};
    use tui_model::{AdapterInfo, CapabilitySet, caps};
    use tui_render::{Rect, TextCache};
    use tui_shell::{Shell, default_keymap};

    use crate::Outcome;
    use crate::view::{Cx, Surface, View};

    fn shell(capabilities: CapabilitySet) -> Shell {
        Shell::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            capabilities,
        )
    }

    fn cx<'a>(context: &'static str, view: Option<&'a dyn View>, edit_keys: bool) -> SheetCx<'a> {
        SheetCx {
            context,
            view,
            overlay: None,
            edit_keys,
        }
    }

    fn keys_of<'a>(sheet: &'a Sheet, title: &str) -> Vec<&'a str> {
        sheet
            .groups
            .iter()
            .find(|group| group.title == title)
            .unwrap_or_else(|| panic!("missing group {title}"))
            .entries
            .iter()
            .map(|entry| entry.keys.as_str())
            .collect()
    }

    /// 只回答速查问题的视图：面板测屏组与去重，不测绘制
    struct Stub;
    impl View for Stub {
        fn handle(
            &mut self,
            _cx: &Cx<'_>,
            _msg: &crate::Effect,
            _cache: &mut TextCache,
        ) -> Outcome {
            Outcome::default()
        }

        fn render(&mut self, _cx: &Cx<'_>, _area: Rect, _cache: &mut TextCache) -> Surface {
            unimplemented!("the sheet never renders a view")
        }

        fn claims(&self, _app: &AppState, key: tui_input::KeyEvent) -> bool {
            key.code == KeyCode::Enter
        }

        fn shortcuts(&self, _app: &AppState) -> Vec<Entry> {
            vec![Entry::key(KeyCode::Enter, "stub".to_owned())]
        }
    }

    #[test]
    fn the_global_group_lists_navigation_keys_and_bound_actions() {
        let shell = shell(CapabilitySet::new());
        let sheet = sheet(&shell.state, &default_keymap(), cx("sessions", None, false));
        let keys = keys_of(&sheet, t("shortcuts.group.global"));
        for expected in ["Ctrl+S", "Ctrl+,", "Ctrl+D", "F1"] {
            assert!(keys.contains(&expected), "{expected} missing: {keys:?}");
        }
        // 这一屏没有输入位：编辑组不出现
        assert!(!keys.contains(&"Ctrl+A"), "edit key leaked: {keys:?}");
    }

    #[test]
    fn the_files_sheet_drops_the_scroll_bounds_it_does_not_consume() {
        let shell = shell(CapabilitySet::new());
        let keymap = default_keymap();
        let files = sheet(&shell.state, &keymap, cx(FILES, None, false));
        let keys = keys_of(&files, t("shortcuts.group.global"));
        assert!(!keys.contains(&"Ctrl+Home"), "{keys:?}");
        assert!(!keys.contains(&"Ctrl+End"), "{keys:?}");

        // 别的屏照常列：置顶/置底是全局导航键
        let chat = sheet(&shell.state, &keymap, cx("chat", None, false));
        let keys = keys_of(&chat, t("shortcuts.group.global"));
        assert!(keys.contains(&"Ctrl+Home"), "{keys:?}");
        assert!(keys.contains(&"Ctrl+End"), "{keys:?}");
    }

    #[test]
    fn the_window_group_covers_every_column_key() {
        let shell = shell(CapabilitySet::new());
        let sheet = sheet(&shell.state, &default_keymap(), cx("sessions", None, false));
        let keys = keys_of(&sheet, t("shortcuts.group.window"));
        assert_eq!(keys.len(), 4, "{keys:?}");
        assert!(keys.contains(&"Alt+Left/Right"), "{keys:?}");
        assert!(keys.contains(&"Alt+\\"), "{keys:?}");
        assert!(keys.contains(&"Alt+W"), "{keys:?}");
        assert!(keys.contains(&"Alt+, / Alt+."), "{keys:?}");
    }

    #[test]
    fn a_screen_group_takes_its_chords_out_of_the_global_group() {
        let shell = shell(CapabilitySet::new());
        let stub = Stub;
        let sheet = sheet(
            &shell.state,
            &default_keymap(),
            cx("sessions", Some(&stub), false),
        );
        assert_eq!(keys_of(&sheet, t("shortcuts.group.screen")), vec!["Enter"]);
        let global = keys_of(&sheet, t("shortcuts.group.global"));
        assert!(
            !global.contains(&"Enter"),
            "global kept a screen chord: {global:?}"
        );
        assert!(global.contains(&"Ctrl+D"), "{global:?}");
    }

    #[test]
    fn rebinding_moves_the_shortcut_key() {
        let shell = shell(CapabilitySet::new());
        let mut keymap = default_keymap();
        keymap
            .rebind(
                &Action::OpenShortcuts,
                &[Chord::new(KeyCode::F(2), Modifiers::NONE)],
            )
            .unwrap();
        let sheet = sheet(&shell.state, &keymap, cx("sessions", None, false));
        let keys = keys_of(&sheet, t("shortcuts.group.global"));
        assert!(keys.contains(&"F2"), "rebind not shown: {keys:?}");
        assert!(!keys.contains(&"F1"), "stale key shown: {keys:?}");
    }

    #[test]
    fn actions_without_their_capabilities_stay_out() {
        let keymap = default_keymap();
        let bare = shell(CapabilitySet::new());
        let bare_sheet = sheet(&bare.state, &keymap, cx(GLOBAL, None, false));
        let keys = keys_of(&bare_sheet, t("shortcuts.group.global"));
        assert!(!keys.contains(&"Ctrl+P"), "{keys:?}");

        let capable = shell(CapabilitySet::new().with(caps::STATUS_FIELDS));
        let capable_sheet = sheet(&capable.state, &keymap, cx(GLOBAL, None, false));
        let keys = keys_of(&capable_sheet, t("shortcuts.group.global"));
        assert!(keys.contains(&"Ctrl+P"), "{keys:?}");
    }

    /// 只回答速查问题的浮层：验分组顺序与跨组去重，不测绘制
    struct StubOverlay;

    impl crate::popups::Overlay for StubOverlay {
        fn kind(&self) -> crate::popups::OverlayId {
            crate::popups::OverlayId::HISTORY
        }

        fn handle(
            &mut self,
            _cx: &mut crate::popups::HandleCx<'_>,
            _effect: &crate::Effect,
        ) -> crate::popups::PopupOutcome {
            crate::popups::PopupOutcome::default()
        }

        fn render<'a>(
            &'a mut self,
            _cx: &mut crate::popups::Ctx<'_>,
        ) -> Option<(tui_render::Node<'a>, Option<tui_render::TextPoint>)> {
            None
        }

        fn claims(&self, key: tui_input::KeyEvent) -> bool {
            key.code == KeyCode::Enter
        }

        fn shortcuts(&self, _session: Option<&tui_shell::SessionEntry>) -> Vec<Entry> {
            vec![Entry::key(KeyCode::Enter, "accept".to_owned())]
        }
    }

    #[test]
    fn the_overlay_group_leads_and_keeps_its_chords_out_of_the_global_group() {
        let shell = shell(CapabilitySet::new());
        let stub = StubOverlay;
        let sheet = sheet(
            &shell.state,
            &default_keymap(),
            SheetCx {
                overlay: Some(OverlayCx {
                    overlay: &stub,
                    session: None,
                }),
                ..cx("sessions", None, false)
            },
        );
        let titles: Vec<&str> = sheet
            .groups
            .iter()
            .map(|group| group.title.as_str())
            .collect();
        assert_eq!(
            titles,
            vec![
                t("shortcuts.group.overlay"),
                t("shortcuts.group.window"),
                t("shortcuts.group.global"),
            ],
            "{titles:?}"
        );
        // 浮层先占了 Enter，全局组的「发送」不再重复
        let global = keys_of(&sheet, t("shortcuts.group.global"));
        assert!(!global.contains(&"Enter"), "{global:?}");
        assert!(global.contains(&"Ctrl+D"), "{global:?}");
    }

    /// 自报键位上下文的浮层：验 keymap 条目先收、裸键去重
    struct ContextOverlay;

    const TEST_CONTEXT: &str = "test-overlay";

    impl crate::popups::Overlay for ContextOverlay {
        fn kind(&self) -> crate::popups::OverlayId {
            crate::popups::OverlayId::HISTORY
        }

        fn handle(
            &mut self,
            _cx: &mut crate::popups::HandleCx<'_>,
            _effect: &crate::Effect,
        ) -> crate::popups::PopupOutcome {
            crate::popups::PopupOutcome::default()
        }

        fn render<'a>(
            &'a mut self,
            _cx: &mut crate::popups::Ctx<'_>,
        ) -> Option<(tui_render::Node<'a>, Option<tui_render::TextPoint>)> {
            None
        }

        fn keymap_context(&self) -> Option<&'static str> {
            Some(TEST_CONTEXT)
        }

        fn claims(&self, key: tui_input::KeyEvent) -> bool {
            key.code == KeyCode::Enter
        }

        fn shortcuts(&self, _session: Option<&tui_shell::SessionEntry>) -> Vec<Entry> {
            vec![Entry::key(KeyCode::Enter, "accept".to_owned())]
        }
    }

    #[test]
    fn an_overlay_context_leads_with_its_keymap_bindings() {
        let shell = shell(CapabilitySet::new());
        let mut keymap = default_keymap();
        keymap.push(
            TEST_CONTEXT,
            Chord::new(KeyCode::F(1), Modifiers::NONE),
            Action::OpenShortcuts,
        );
        keymap.push(
            TEST_CONTEXT,
            Chord::new(KeyCode::Enter, Modifiers::NONE),
            Action::Confirm,
        );
        let stub = ContextOverlay;
        let sheet = sheet(
            &shell.state,
            &keymap,
            SheetCx {
                overlay: Some(OverlayCx {
                    overlay: &stub,
                    session: None,
                }),
                ..cx("sessions", None, false)
            },
        );
        assert_eq!(
            keys_of(&sheet, t("shortcuts.group.overlay")),
            vec!["F1", "Enter"],
            "keymap 条目在前，手写的 Enter 不重复"
        );
        let global = keys_of(&sheet, t("shortcuts.group.global"));
        assert!(!global.contains(&"F1"), "F1 已归浮层: {global:?}");
        assert!(global.contains(&"Ctrl+D"), "{global:?}");
    }

    #[test]
    fn a_confirm_box_lists_both_of_its_choices() {
        let confirm = crate::popups::ConfirmOverlay::interrupt(tui_model::SessionId::new("s-1"));
        let entries = crate::popups::Overlay::shortcuts(&confirm, None);
        let keys: Vec<&str> = entries.iter().map(|entry| entry.keys.as_str()).collect();
        assert_eq!(keys, vec!["Enter / y", "Esc / n"]);
    }
}
