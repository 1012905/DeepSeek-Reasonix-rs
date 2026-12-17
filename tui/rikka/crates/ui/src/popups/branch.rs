//! 分支管理浮层：本地/远程分支列表 + 该分支的落地目标
//!
//! 两段同屏：↑↓ 在分支列表走，Tab 进目标列表，↵ 确定。鼠标单击分支行记录
//! 「在当前目录切换」但不关窗，双击或点目标行才确定；分支只写回待选，
//! 真正的 checkout/worktree 在落地页发首句时才做

use std::path::{Path, PathBuf};

use tui_fs::git::{BranchCatalog, BranchRef, WorktreeChoice};
use tui_input::{Chord, KeyCode, KeyEvent, Modifiers};
use tui_render::{Constraint, Direction, Node, Rect, StackNode, Style, TextPoint};
use tui_shell::Action;

use super::{Ctx, HandleCx, Outside, Overlay, OverlayId, PopupOutcome, dismisses};
use crate::i18n::t;
use crate::shortcuts::Entry;
use rikka_tui::button::{Item, Primary};
use rikka_tui::list::{ClickEntry, ListCursor, click_row, hover_row};
use rikka_tui::select::SelectRow;
use rikka_tui::surface::{
    Anchor, Extent, Footer, Shell, Title, fit, inner_width, list_row, place, push_line, shell,
    strip_break, text_row,
};
use rikka_tui::theme::Theme;

const PANEL: &str = "branch-panel";
const ROW: &str = "branch-row:";
const TARGET: &str = "branch-target:";
const SURFACE: &str = "overlay-branch";
const CLOSE: &str = "branch:close";
const ADOPT: &str = "branch:adopt";
/// 面板除列表外的固定行：上下边框、底栏、段间距、目标标题与一行余量
const CHROME_ROWS: u16 = 7;
const MAX_BRANCH_ROWS: usize = 8;
const MAX_TARGET_ROWS: usize = 4;

/// 一次待选：目录、分支与落地方式
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchChoice {
    pub dir: PathBuf,
    pub branch: BranchRef,
    pub display: String,
    pub target: WorktreeChoice,
}

impl BranchChoice {
    /// 本地分支短名；远程分支去掉远程前缀
    pub fn local_name(&self) -> &str {
        match &self.branch {
            BranchRef::Local(name) => name,
            BranchRef::Remote { name, .. } => name,
        }
    }
}

#[derive(Debug)]
pub struct BranchOverlay {
    dir: PathBuf,
    catalog: BranchCatalog,
    rows: Vec<BranchRow>,
    branch_cursor: ListCursor,
    target_cursor: ListCursor,
    focus: Focus,
    /// 已记录的待选：打开时用于标记，点分支行后同步
    choice: Option<BranchChoice>,
    /// 当前高亮分支的目标列表；随分支移动重建
    targets: Vec<TargetRow>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Focus {
    Branches,
    Targets,
}

#[derive(Debug, Clone)]
struct BranchRow {
    branch: BranchRef,
    display: String,
    current: bool,
    checked_out: bool,
}

#[derive(Debug, Clone)]
enum TargetRow {
    /// 被其他 worktree 占用的分支不能在这里 checkout
    Checkout {
        blocked: bool,
    },
    Worktree {
        path: PathBuf,
        main: bool,
        current: bool,
    },
    New {
        derived: bool,
    },
}

impl TargetRow {
    fn matches(&self, choice: &WorktreeChoice) -> bool {
        match (self, choice) {
            (Self::Checkout { .. }, WorktreeChoice::Current) => true,
            (Self::Worktree { path, .. }, WorktreeChoice::Existing(other)) => path == other,
            (Self::New { .. }, WorktreeChoice::New) => true,
            _ => false,
        }
    }

    fn choice(&self) -> WorktreeChoice {
        match self {
            Self::Checkout { .. } => WorktreeChoice::Current,
            Self::Worktree { path, .. } => WorktreeChoice::Existing(path.clone()),
            Self::New { .. } => WorktreeChoice::New,
        }
    }

    fn blocked(&self) -> bool {
        matches!(self, Self::Checkout { blocked: true })
    }
}

impl BranchOverlay {
    pub fn new(dir: PathBuf, catalog: BranchCatalog, choice: Option<BranchChoice>) -> Self {
        let rows = branch_rows(&catalog);
        let mut branch_cursor = ListCursor::default();
        let initial = choice
            .as_ref()
            .and_then(|choice| rows.iter().position(|row| row.branch == choice.branch))
            .or_else(|| rows.iter().position(|row| row.current))
            .unwrap_or(0);
        branch_cursor.select(initial, rows.len());
        let mut overlay = Self {
            dir,
            catalog,
            rows,
            branch_cursor,
            target_cursor: ListCursor::default(),
            focus: Focus::Branches,
            choice,
            targets: Vec::new(),
        };
        overlay.refresh_targets();
        if let Some(choice) = overlay.choice.clone()
            && choice.dir == overlay.dir
            && let Some(index) = overlay
                .targets
                .iter()
                .position(|target| target.matches(&choice.target))
        {
            overlay.target_cursor.select(index, overlay.targets.len());
        }
        overlay
    }

    fn selected_row(&self) -> Option<&BranchRow> {
        self.rows.get(self.branch_cursor.selected())
    }

    fn refresh_targets(&mut self) {
        self.targets = self.targets_for();
        self.target_cursor.clamp(self.targets.len());
    }

    fn targets_for(&self) -> Vec<TargetRow> {
        let Some(row) = self.selected_row() else {
            return Vec::new();
        };
        let mut targets = Vec::with_capacity(2);
        // 当前分支的 checkout 是空操作；已在别的 worktree 检出的不能在这里切
        targets.push(TargetRow::Checkout {
            blocked: row.checked_out && !row.current,
        });
        if let BranchRef::Local(name) = &row.branch {
            for worktree in &self.catalog.worktrees {
                if worktree.branch.as_deref() == Some(name.as_str()) {
                    targets.push(TargetRow::Worktree {
                        path: worktree.path.clone(),
                        main: worktree.main,
                        current: tui_fs::relative_to(&worktree.path, &self.dir).is_some(),
                    });
                }
            }
        }
        targets.push(TargetRow::New {
            derived: row.checked_out,
        });
        targets
    }

    fn move_branch(&mut self, delta: i32) {
        if self.branch_cursor.move_selection(delta, self.rows.len()) {
            self.refresh_targets();
            self.target_cursor.reset();
        }
    }

    fn move_target(&mut self, delta: i32) {
        self.target_cursor.move_selection(delta, self.targets.len());
    }

    fn scroll(&mut self, delta: i32) {
        match self.focus {
            Focus::Branches => self.branch_cursor.scroll(delta, self.rows.len()),
            Focus::Targets => self.target_cursor.scroll(delta, self.targets.len()),
        };
    }

    fn toggle_focus(&mut self) {
        self.focus = match self.focus {
            Focus::Branches => Focus::Targets,
            Focus::Targets => Focus::Branches,
        };
    }

    fn back(&mut self, outcome: &mut PopupOutcome) {
        if self.focus == Focus::Targets {
            self.focus = Focus::Branches;
        } else {
            outcome.close = true;
        }
    }

    /// 记录当前高亮分支与目标；`close` 为假时只写回待选，窗口留着换目标
    fn choose(&mut self, close: bool, outcome: &mut PopupOutcome) {
        let Some(row) = self.selected_row().cloned() else {
            return;
        };
        let target = match self.focus {
            Focus::Branches => {
                // 分支列表上的确认 = 在当前目录切换
                if self.targets.first().is_some_and(TargetRow::blocked) {
                    return;
                }
                WorktreeChoice::Current
            }
            Focus::Targets => {
                let Some(target) = self.targets.get(self.target_cursor.selected()) else {
                    return;
                };
                if target.blocked() {
                    return;
                }
                target.choice()
            }
        };
        let choice = BranchChoice {
            dir: self.dir.clone(),
            branch: row.branch,
            display: row.display,
            target,
        };
        self.choice = Some(choice.clone());
        outcome.branch_pick = Some(choice);
        if close {
            outcome.close = true;
        }
    }

    fn click(&mut self, id: &str, count: u8, outcome: &mut PopupOutcome) {
        if id == CLOSE {
            outcome.close = true;
            return;
        }
        if id == ADOPT {
            self.choose(true, outcome);
            return;
        }
        if let Some((_, entered)) = click_row(
            &mut self.branch_cursor,
            id,
            ROW,
            self.rows.len(),
            count,
            ClickEntry::Double,
        ) {
            self.focus = Focus::Branches;
            self.refresh_targets();
            self.target_cursor.reset();
            // 被别的 worktree 占用的分支 choose 会提前返回，选中与目标列表也得重画
            self.choose(entered, outcome);
            return;
        }
        if let Some((_, entered)) = click_row(
            &mut self.target_cursor,
            id,
            TARGET,
            self.targets.len(),
            count,
            ClickEntry::Single,
        ) {
            self.focus = Focus::Targets;
            if entered {
                self.choose(true, outcome);
            }
        }
    }

    fn hover(&mut self, target: Option<&str>) {
        let on_row = hover_row(target, ROW, self.rows.len());
        let on_target = hover_row(target, TARGET, self.targets.len());
        self.branch_cursor.set_hover(on_row, self.rows.len());
        self.target_cursor.set_hover(on_target, self.targets.len());
    }
}

fn branch_rows(catalog: &BranchCatalog) -> Vec<BranchRow> {
    let mut rows = Vec::with_capacity(catalog.local.len() + catalog.remote.len());
    for name in &catalog.local {
        let checked_out = catalog
            .worktrees
            .iter()
            .any(|worktree| worktree.branch.as_deref() == Some(name.as_str()));
        rows.push(BranchRow {
            branch: BranchRef::Local(name.clone()),
            display: name.clone(),
            current: catalog.current.as_deref() == Some(name),
            checked_out,
        });
    }
    for remote in &catalog.remote {
        // 同名本地已存在时远程行没有意义，且选中会撞本地分支
        if catalog.local.iter().any(|name| name == &remote.name) {
            continue;
        }
        rows.push(BranchRow {
            branch: BranchRef::Remote {
                remote: remote.remote.clone(),
                name: remote.name.clone(),
            },
            display: format!("{}/{}", remote.remote, remote.name),
            current: false,
            checked_out: false,
        });
    }
    rows
}

pub(super) fn compose(
    overlay: &mut BranchOverlay,
    content: Rect,
    theme: &Theme,
    hover: Option<&str>,
) -> Node<'static> {
    let branch_len = overlay.rows.len();
    let target_len = overlay.targets.len();
    let max_body = usize::from(content.height.saturating_sub(CHROME_ROWS)).max(2);
    let branch_visible = if branch_len == 0 {
        1
    } else {
        branch_len
            .clamp(1, MAX_BRANCH_ROWS)
            .min(max_body.saturating_sub(2).max(1))
    };
    let target_visible = if branch_len == 0 {
        0
    } else {
        target_len
            .clamp(1, MAX_TARGET_ROWS)
            .min(max_body.saturating_sub(branch_visible).max(1))
    };
    overlay.branch_cursor.set_visible(branch_visible);
    overlay.branch_cursor.clamp(branch_len);
    overlay.target_cursor.set_visible(target_visible.max(1));
    overlay.target_cursor.clamp(target_len);
    let branch_start = overlay.branch_cursor.start(branch_len);
    let target_start = overlay.target_cursor.start(target_len);
    let body_rows = branch_visible
        + if branch_len == 0 {
            0
        } else {
            2 + target_visible
        };
    let height = u16::try_from(body_rows + 4)
        .unwrap_or(u16::MAX)
        .min(content.height.max(1));
    let width = content.width.saturating_sub(2).clamp(1, 76);
    let rect = place(Extent { width, height }, Anchor::Center, content, content);
    let inner = inner_width(rect.width);
    let focused = overlay.focus;
    let mut stack = StackNode::new(Direction::Vertical);

    if branch_len == 0 {
        let mut spans = Vec::new();
        push_line(
            &mut spans,
            fit(&format!("  {}", t("branch.empty")), inner),
            theme.dim(),
            None,
        );
        strip_break(&mut spans);
        stack = stack.child(Constraint::Length(1), text_row(spans));
    } else {
        for (offset, row) in overlay
            .rows
            .iter()
            .skip(branch_start)
            .take(branch_visible)
            .enumerate()
        {
            let index = branch_start + offset;
            let pending = overlay
                .choice
                .as_ref()
                .is_some_and(|choice| choice.dir == overlay.dir && choice.branch == row.branch);
            let prefix = if row.current {
                "  ● "
            } else if pending {
                "  * "
            } else {
                "    "
            };
            let style = if index == overlay.branch_cursor.selected() {
                Style::new().fg(theme.text)
            } else if row.current {
                theme.accent()
            } else {
                theme.body()
            };
            let mut text = row.display.clone();
            let mut note = None;
            if row.current {
                note = Some(t("branch.current"));
            } else if row.checked_out {
                note = Some(t("branch.checked_out"));
            } else if matches!(row.branch, BranchRef::Remote { .. }) {
                note = Some(t("branch.remote"));
            }
            if let Some(note) = note {
                text.push_str("  ");
                text.push_str(note);
            }
            let mut select = SelectRow::new(&text, style).prefix(prefix);
            let hovered = overlay.branch_cursor.hover() == Some(index);
            if index == overlay.branch_cursor.selected() {
                select = select.fill(theme.accent_soft());
            } else if hovered {
                select = select.fill(theme.hover());
            }
            stack = stack.child(
                Constraint::Length(1),
                list_row(
                    SURFACE,
                    format!("{SURFACE}#b{index}"),
                    index,
                    inner,
                    select.fill_style(),
                    Some(format!("{ROW}{index}")),
                    vec![select.text_span(inner)],
                ),
            );
        }
        stack = stack.child(Constraint::Length(1), Node::Empty);
        let title_style = if focused == Focus::Targets {
            theme.accent()
        } else {
            theme.dim()
        };
        let mut header = Vec::new();
        push_line(
            &mut header,
            fit(&format!("  {}", t("branch.targets")), inner),
            title_style,
            None,
        );
        strip_break(&mut header);
        stack = stack.child(Constraint::Length(1), text_row(header));
        for (offset, target) in overlay
            .targets
            .iter()
            .skip(target_start)
            .take(target_visible)
            .enumerate()
        {
            let index = target_start + offset;
            let selected = index == overlay.target_cursor.selected();
            let hovered = overlay.target_cursor.hover() == Some(index);
            let (text, style) = target_text(target, overlay, inner, theme);
            let mut select = SelectRow::new(&text, style).prefix("    ");
            if selected {
                select = select.fill(theme.accent_soft());
            } else if hovered {
                select = select.fill(theme.hover());
            }
            let flow = branch_len + index;
            stack = stack.child(
                Constraint::Length(1),
                list_row(
                    SURFACE,
                    format!("{SURFACE}#t{index}"),
                    flow,
                    inner,
                    select.fill_style(),
                    Some(format!("{TARGET}{index}")),
                    vec![select.text_span(inner)],
                ),
            );
        }
    }

    let footer = Footer::hints(vec![
        Item::label(t("overlay.options_select")),
        Item::label(t("branch.key_target")),
    ])
    .primary(Primary::solid(ADOPT, t("branch.confirm"), theme));
    shell(
        rect,
        Shell::new(theme.overlay_border())
            .shield(PANEL)
            .title(Title::new(t("branch.title")).close(CLOSE))
            .footer(footer)
            .hover(hover),
        theme,
        Node::Stack(stack),
    )
}

fn target_text(
    target: &TargetRow,
    overlay: &BranchOverlay,
    inner: u16,
    theme: &Theme,
) -> (String, Style) {
    match target {
        TargetRow::Checkout { blocked } => {
            let remote = overlay
                .selected_row()
                .is_some_and(|row| matches!(row.branch, BranchRef::Remote { .. }));
            let text = if remote {
                t("branch.checkout_remote")
            } else {
                t("branch.checkout")
            };
            let text = if *blocked {
                format!("{text}  {}", t("branch.checkout_blocked"))
            } else {
                text.to_owned()
            };
            let style = if *blocked { theme.dim() } else { theme.body() };
            (text, style)
        }
        TargetRow::Worktree {
            path,
            main,
            current,
        } => {
            let path = path_text(path, inner.saturating_sub(14));
            let mut text = format!("{}  {path}", t("branch.worktree"));
            if *main {
                text.push_str("  ");
                text.push_str(t("branch.main_worktree"));
            }
            if *current {
                text.push_str("  ");
                text.push_str(t("branch.current"));
            }
            (text, theme.body())
        }
        TargetRow::New { derived } => {
            let text = if *derived {
                t("branch.new_worktree_derived")
            } else {
                t("branch.new_worktree")
            };
            (format!("+ {text}"), theme.body())
        }
    }
}

fn path_text(path: &Path, room: u16) -> String {
    let text = tui_fs::display_path(path);
    let tail = rikka_tui::text::tail(&text, room);
    if tail.len() < text.len() {
        format!("…{tail}")
    } else {
        tail.to_owned()
    }
}

pub(super) fn outside() -> Outside {
    Outside {
        hits: &[PANEL, CLOSE, ADOPT],
        prefixes: &[ROW, TARGET],
        surfaces: &[SURFACE],
    }
}

impl Overlay for BranchOverlay {
    fn kind(&self) -> OverlayId {
        OverlayId::BRANCH
    }

    /// 分支面板压在会话窗口之上、确认框之下
    fn rank(&self) -> u8 {
        20
    }

    fn handle(&mut self, _cx: &mut HandleCx<'_>, effect: &crate::Effect) -> PopupOutcome {
        let mut outcome = PopupOutcome::default();
        match effect {
            _ if dismisses(effect) => self.back(&mut outcome),
            crate::Effect::Action(Action::SendPrompt | Action::Confirm) => {
                self.choose(true, &mut outcome)
            }
            crate::Effect::Action(Action::ScrollUp) => self.scroll(-1),
            crate::Effect::Action(Action::ScrollDown) => self.scroll(1),
            crate::Effect::Action(Action::PageUp) => {
                if self.focus == Focus::Branches {
                    self.move_branch(-5);
                } else {
                    self.move_target(-5);
                }
            }
            crate::Effect::Action(Action::PageDown) => {
                if self.focus == Focus::Branches {
                    self.move_branch(5);
                } else {
                    self.move_target(5);
                }
            }
            crate::Effect::Action(_) => {}
            crate::Effect::Key(key) => match key.code {
                KeyCode::Enter => self.choose(true, &mut outcome),
                KeyCode::Tab => self.toggle_focus(),
                KeyCode::Up => {
                    if self.focus == Focus::Branches {
                        self.move_branch(-1);
                    } else {
                        self.move_target(-1);
                    }
                }
                KeyCode::Down => {
                    if self.focus == Focus::Branches {
                        self.move_branch(1);
                    } else {
                        self.move_target(1);
                    }
                }
                _ => {}
            },
            crate::Effect::Hit { id, count, .. } => self.click(id, *count, &mut outcome),
            crate::Effect::Hover(target) => self.hover(target.as_deref()),
            crate::Effect::Scroll { lines, .. } => self.scroll(lines.signum()),
            crate::Effect::Caret { .. }
            | crate::Effect::Paste(_)
            | crate::Effect::CopyText(_)
            | crate::Effect::CopyRefused(_)
            | crate::Effect::CopyFocus
            | crate::Effect::SelectionChanged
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
        outcome
    }

    fn render<'a>(&'a mut self, cx: &mut Ctx<'_>) -> Option<(Node<'a>, Option<TextPoint>)> {
        Some((compose(self, cx.layout.content, cx.theme, cx.hover), None))
    }

    fn owns_scroll(&self, target: Option<&str>) -> bool {
        target.is_some_and(|id| {
            id == PANEL || id.starts_with(ROW) || id.starts_with(TARGET) || id == SURFACE
        })
    }

    fn outside(&self) -> Option<Outside> {
        Some(outside())
    }

    fn claims(&self, key: KeyEvent) -> bool {
        matches!(
            key.code,
            KeyCode::Esc
                | KeyCode::Enter
                | KeyCode::Tab
                | KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
        )
    }

    fn shortcuts(&self, _session: Option<&tui_shell::SessionEntry>) -> Vec<Entry> {
        let bare = |code| Chord::new(code, Modifiers::NONE);
        vec![
            Entry::new(
                vec![bare(KeyCode::Up), bare(KeyCode::Down)],
                t("shortcut.move").to_owned(),
            ),
            Entry::key(KeyCode::Tab, t("branch.key_target_short").to_owned()),
            Entry::key(KeyCode::Enter, t("shortcut.confirm").to_owned()),
            Entry::key(KeyCode::Esc, t("shortcut.close").to_owned()),
        ]
    }
}
