//! 落地页：品牌区、输入卡、最近会话与底角铭牌
//!
//! 输入卡复用对话屏的草稿卡，但文本区域名不同：列版里落地页与对话可以同屏，
//! 两处都叫 `draft` 会让可点击的落点撞车。命令补全也压进同一个浮层栈，差别只在
//! 宿主是屏幕级、没有会话：候选按无会话前提过滤，技能改用目录级技能目录；
//! `/skill:<name> [任务]` 先建会话再触发，与 `/goal` 同一条路

pub(crate) mod view;

use std::path::{Path, PathBuf};
#[cfg(feature = "media")]
use std::sync::Arc;

use tui_fs::git::{BranchTarget, WorktreeChoice};
use tui_input::KeyCode;
use tui_input::{Chord, EditCommand, Modifiers, Motion};
use tui_model::{PromptDelivery, caps};
use tui_render::{
    Align, Constraint, Direction, Node, Rect, Size, StackNode, Style, TextCache, TextNode,
    TextPoint, WrapMode,
};
#[cfg(feature = "media")]
use tui_render::{ImageClass, ImageNode, ImageQuality};
use tui_shell::Action;
use tui_shell::{AppState, action_available};

use crate::SkillCommand;
use crate::focus::{FocusEdit, TextFocus, ViewRoute};
use crate::i18n::{effort_label, status_key, t, tf};
use crate::input::{CaretTarget, FieldHost, apply_edit, cut_text};
#[cfg(feature = "media")]
use crate::logo::LOGO_PLACEMENT_PREFIX;
use crate::logo::{HERO_GAP, HeroContent, HeroItem, HeroStage};
#[cfg(feature = "media")]
use crate::media::halfblock_node;
use crate::popups;
use crate::screens::chat::{DRAFT_ICON, draft_prefix};
use crate::theme::effort_style;
use crate::view::{Cx, Surface, View};
use crate::{KernelCommand, KernelEntry, Outcome, Screen, UiAction, WindowId};
use rikka_tui::button::{Button, ButtonNode};
use rikka_tui::editor::Editor;
use rikka_tui::field::{FieldIcon, FieldScroll};
use rikka_tui::list::{ClickEntry, ListCursor, click_row, hover_row, parse_row};
use rikka_tui::node;
use rikka_tui::text;
use rikka_tui::theme::Theme;

/// 落地页草稿的文本区域名；与对话草稿分开，两列同屏时落点才不串
pub const LAUNCHPAD_DRAFT_ID: &str = "launchpad-draft";
/// 输入卡左边框上的会话管理按钮；落地页没有会话，命中 id 不带前缀
const LAUNCHPAD_SESSIONS: &str = "launchpad-sessions";

/// 落地页草稿的输入位形态：与对话草稿同款卡片，只有区域名不同
pub(crate) fn draft_field(draft: &Editor) -> rikka_tui::field::FieldSpec<'static> {
    rikka_tui::field::FieldSpec::chat(
        LAUNCHPAD_DRAFT_ID,
        draft_prefix(draft),
        t("editor.placeholder"),
    )
    .with_mode_tag(draft)
}

/// 输入卡的宽度：内容区两侧各留两列，居中摆放；上下限只在这里定义
fn input_width(content_width: u16) -> u16 {
    content_width.saturating_sub(4).clamp(20, 76)
}

/// 草稿正文按卡内宽度软换行后的行数：建树前先量，卡片高度跟着它走
pub(crate) fn draft_rows(draft: &Editor, content_width: u16, cache: &mut TextCache) -> u16 {
    draft_field(draft).rows(draft, input_width(content_width), cache)
}

/// 最近会话最多列出这么多条；选中索引与悬停都收敛到这个范围内
const RECENT_LIMIT: usize = 3;

/// 落地页的两个聚焦组件：一屏摆着输入卡与最近会话，键盘只归其中一个
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum LaunchpadFocus {
    /// 输入卡：收字符、编辑键与 caret
    #[default]
    Input,
    /// 最近会话：上下键移动选中，Enter 进入
    Recent,
}

/// 输入卡最小三行：上下边框各一行，正文一行
const INPUT_MIN_ROWS: u16 = 3;
/// 输入卡最大十行：上下边框各一行，正文最多 8 行
const INPUT_MAX_ROWS: u16 = 10;

/// 品牌区可用的行数：内容区扣掉提示语、间距行、输入卡最小高度、选择器行与底栏
pub(crate) fn hero_budget(app: &AppState, content_height: u16) -> u16 {
    content_height
        .saturating_sub(1)
        .saturating_sub(u16::from(tip_gap(content_height)))
        .saturating_sub(INPUT_MIN_ROWS)
        .saturating_sub(u16::from(pickers_present(app)))
        .saturating_sub(1)
}

/// 提示语与输入卡之间是否留一行空白
fn tip_gap(content_height: u16) -> bool {
    content_height >= 12
}

/// 模型、思考等级与 Agent 是否至少有一行选择器
fn pickers_present(app: &AppState) -> bool {
    app.has(caps::MODELS_LIST) || app.has(caps::MODELS_EFFORT) || app.has(caps::AGENTS_LIST)
}

/// 落地页的竖向版面
///
/// 栈里两段填充把内容顶在中间，输入卡的行号没法从建树结果回读，而补全列表要
/// 贴在卡片上沿：所以先解算再建树，行高只在这里算一次，建树照抄
#[derive(Debug, Clone, Copy)]
pub struct LaunchpadLayout {
    pub content: Rect,
    /// 输入卡这一帧的矩形：宽度已含居中坐标，补全按它定位
    pub input: Rect,
    /// 品牌区行数：由选中阶段的实测高度决定
    hero: u16,
    /// 最近会话条数：矮屏整块不出现
    recent: usize,
    /// 输入卡上方与下方的填充行
    top: u16,
    bottom: u16,
    /// 提示语与输入卡之间的一行留白
    tip_gap: bool,
    /// 模型与 Agent 两个选择器共占一行：左端贴输入卡左沿，右端贴右沿
    model: bool,
    /// 思考等级夹在模型与 Agent 之间；只有显式选过时才有内容
    effort: bool,
    agent: bool,
}

impl LaunchpadLayout {
    /// `draft_rows` 是草稿正文按卡内宽度软换行后的行数：卡片随它长高，封顶
    /// [`INPUT_MAX_ROWS`]。`hero_rows` 是选中品牌阶段的行数，品牌区高度只在这里
    /// 进版面。高度不够时先撤最近会话，再按余量压卡片，正文最小一行；输入卡
    /// 是正在写的东西，不被挤出
    pub fn solve(app: &AppState, content: Rect, draft_rows: u16, hero_rows: u16) -> Self {
        let mut recent = if content.height >= 18 {
            app.sessions.len().min(RECENT_LIMIT)
        } else {
            0
        };
        let tip_gap = tip_gap(content.height);
        let model = app.has(caps::MODELS_LIST);
        let effort = app.has(caps::MODELS_EFFORT);
        let agent = app.has(caps::AGENTS_LIST);
        let pickers = pickers_present(app);
        let mut input_rows = draft_rows
            .saturating_add(2)
            .clamp(INPUT_MIN_ROWS, INPUT_MAX_ROWS);
        for _ in 0..4 {
            let fixed = fixed_rows(hero_rows, tip_gap, input_rows, pickers, recent);
            if fixed <= content.height {
                break;
            }
            if recent > 0 {
                recent = 0;
            } else if input_rows > INPUT_MIN_ROWS {
                input_rows = input_rows
                    .saturating_sub(fixed.saturating_sub(content.height))
                    .max(INPUT_MIN_ROWS);
            } else {
                break;
            }
        }
        // 两段 Fill(1) 平分余量，先出现的那段拿整数除法的商
        let (top, bottom) = if content.height >= 8 {
            let remaining = content
                .height
                .saturating_sub(fixed_rows(hero_rows, tip_gap, input_rows, pickers, recent));
            (remaining / 2, remaining - remaining / 2)
        } else {
            (0, 0)
        };
        let width = input_width(content.width);
        let x = content.x + content.width.saturating_sub(width) / 2;
        let y = content
            .y
            .saturating_add(top)
            .saturating_add(hero_rows)
            .saturating_add(1)
            .saturating_add(u16::from(tip_gap));
        Self {
            content,
            input: Rect::new(x, y, width, input_rows),
            hero: hero_rows,
            recent,
            top,
            bottom,
            tip_gap,
            model,
            effort,
            agent,
        }
    }
}

/// 除输入卡之外的固定行数：品牌区、提示语、选择器一行、最近会话块与底角
fn fixed_rows(hero: u16, tip_gap: bool, input_rows: u16, pickers: bool, recent: usize) -> u16 {
    hero.saturating_add(1)
        .saturating_add(u16::from(tip_gap))
        .saturating_add(input_rows)
        .saturating_add(u16::from(pickers))
        .saturating_add(if recent > 0 {
            // 选择器与「最近会话」之间空一行，标题再占一行
            2u16.saturating_add(u16::try_from(recent).unwrap_or(0))
        } else {
            0
        })
        .saturating_add(1)
}

/// 落地页首句的意图：确认之后还要原样发出去
#[derive(Debug, Clone, PartialEq, Eq)]
enum LaunchIntent {
    Prompt { text: String, brief: bool },
    Goal { args: String },
    Skill { skill: String, text: String },
}

/// 确认框背后的待定启动：批准后才取草稿与预选
#[derive(Debug)]
struct PendingBranchStart {
    column: WindowId,
    intent: LaunchIntent,
    target: BranchTarget,
    /// 确认那一刻的目录；确认框可能一直开着，结算时不能再读落地页的 cwd
    cwd: Option<PathBuf>,
}

/// 分支待选对本次发送的落点
enum BranchGate {
    /// 没有待选，或分支与当前一致：按原逻辑
    Plain,
    /// worktree 目标或同分支落地：直接带着目标发
    Start(BranchTarget),
    /// 当前目录换分支：先弹确认
    Confirm(BranchTarget),
}

#[derive(Default)]
pub struct LaunchpadView {
    pub draft: Editor,
    /// 底角 cwd 按钮选中的工作目录；只作用于下一次新建会话
    pub cwd: Option<PathBuf>,
    /// 底角铭牌的仓库分支：记着读的是哪个目录，同一个目录不重读
    branch: Option<BranchLabel>,
    /// 最近会话的选中与悬停；落地页只列三条，用不上窗口脱钩
    cursor: ListCursor,
    /// 键盘焦点落在哪个组件；进入落地页默认输入卡
    focus: LaunchpadFocus,
    /// 上一帧最近会话是否画出来：Tab 只切到看得见的组件
    recent_visible: bool,
    /// Model used by the next `session.create`; `None` means adapter default.
    pub selected_model: Option<String>,
    /// Agent used by the next `session.create`; `None` means adapter default.
    pub selected_agent: Option<String>,
    /// 下一次 `session.create` 的思考等级；`None` 表示跟随默认档
    pub selected_effort: Option<String>,
    /// 草稿卡的卡内滚动、贴边拖选与视觉行移动；与对话屏共用同一份宿主状态
    pub(crate) field: FieldHost,
    /// 分支落地前收起的草稿原文：失败时原样放回
    pub(crate) pending_raw: Option<String>,
    /// 待选分支与落地方式；只作用于下一次新建
    pub(crate) branch_choice: Option<popups::BranchChoice>,
    /// 确认框背后的启动意图
    pending_branch_start: Option<PendingBranchStart>,
    /// 这一轮进入落地页选中的提示语下标；语言切换后按当前语言重取
    tip: Option<usize>,
}

/// 底角铭牌的分支后缀：读的是哪个目录，读出什么
#[derive(Debug, Default)]
struct BranchLabel {
    dir: Option<PathBuf>,
    branch: Option<String>,
}

impl LaunchpadView {
    /// 开关落地页草稿的 vim
    #[cfg(feature = "vim")]
    pub(crate) fn set_vim(&mut self, enabled: bool) {
        self.draft.set_vim_enabled(enabled);
    }

    /// 焦点交给输入卡；列表悬停与拖选都随焦点离开撤掉
    fn focus_input(&mut self) -> bool {
        self.field.drag = None;
        let hover = self.cursor.clear_hover();
        let changed = self.focus != LaunchpadFocus::Input;
        self.focus = LaunchpadFocus::Input;
        changed || hover
    }

    /// 焦点交给最近会话；列表还没画出来时不切，键盘别落进看不见的组件
    fn focus_recent(&mut self, app: &AppState) -> bool {
        if !self.recent_visible || app.sessions.is_empty() {
            return false;
        }
        self.field.drag = None;
        let changed = self.focus != LaunchpadFocus::Recent;
        self.focus = LaunchpadFocus::Recent;
        changed
    }

    /// 草稿走到首/末视觉行：焦点交给最近会话，`up` 决定从哪一端进入
    fn focus_recent_at_edge(&mut self, app: &AppState, up: bool) -> bool {
        if !self.recent_visible || app.sessions.is_empty() {
            return false;
        }
        let len = app.sessions.len().min(RECENT_LIMIT);
        let target = if up { len.saturating_sub(1) } else { 0 };
        self.field.drag = None;
        let selected = self.cursor.select(target, len);
        let changed = self.focus != LaunchpadFocus::Recent;
        self.focus = LaunchpadFocus::Recent;
        changed || selected
    }

    /// 发送草稿。两个组件的确认目标不同：列表焦点进选中的会话，输入卡焦点
    /// 发草稿；补全浮层里按下的回车也走这条
    pub(crate) fn submit(
        &mut self,
        app: &AppState,
        column: WindowId,
        kernels: &[KernelEntry],
        outcome: &mut Outcome,
    ) {
        if self.focus == LaunchpadFocus::Recent {
            if let Some(id) = selected_session(app, self.cursor.selected()) {
                outcome.open_pushing(Screen::Chat(id));
            }
            return;
        }
        let text = self.draft.text().trim().to_owned();
        if text.is_empty() {
            // 空草稿没有可发的东西；最近会话由列表焦点接 Enter
            return;
        }
        if let Some(command) = crate::kernel_command(&text, kernels) {
            match command {
                KernelCommand::Open => {
                    self.draft.take();
                    self.field.touch();
                    outcome.overlay(None, Box::new(popups::open_kernels(kernels)));
                }
                KernelCommand::Switch(id) => {
                    self.draft.take();
                    self.field.touch();
                    outcome.confirm(popups::ConfirmOverlay::kernel_restart(&id));
                }
                KernelCommand::Unknown(id) => {
                    let ids = kernels
                        .iter()
                        .map(|kernel| kernel.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    outcome.reject(tf("kernel.unknown", &[("id", &id), ("ids", &ids)]));
                }
                KernelCommand::Invalid => outcome.reject(t("kernel.usage").to_owned()),
            }
            return;
        }
        let dir = self.effective_dir();
        if let Some(args) = crate::goal_args(&text) {
            // 目标挂在会话上：设定形态先建会话，其余形态由 app 提示
            if matches!(
                crate::parse_goal_command(&args),
                crate::GoalCommand::Set { .. }
            ) {
                self.launch(
                    LaunchIntent::Goal { args },
                    dir.as_deref(),
                    app,
                    column,
                    outcome,
                );
            } else {
                self.emit(LaunchIntent::Goal { args }, None, column, outcome);
            }
        } else if let Some(command) = crate::reserved_command(&text, None, PromptDelivery::Steer) {
            self.draft.take();
            self.field.touch();
            outcome.reserved(command);
        } else if let Some(request) = crate::rcip_request(&text).filter(|_| can_start(app)) {
            // `/rikkatui` 没有收信人：说明并进首句，由 app 在建会话后拼上
            self.launch(
                LaunchIntent::Prompt {
                    text: request,
                    brief: true,
                },
                dir.as_deref(),
                app,
                column,
                outcome,
            );
        } else if let Some(command) = crate::skill_command(&text) {
            // 技能挂在会话上：列举按目录级目录走，触发先建会话再挂技能
            match command {
                SkillCommand::Call { skill, text } => {
                    self.launch_skill(skill, text, app, dir.as_deref(), column, outcome)
                }
                SkillCommand::List => open_skills(self, app, outcome),
                SkillCommand::Unnamed => {
                    self.draft.take();
                    self.field.touch();
                    outcome.info(t("skill.usage"));
                }
            }
        } else if let Some((skill, text)) =
            crate::skill_by_alias(&text, &app.dir_skills.skills, &[], !kernels.is_empty())
        {
            // 目录里认得出这个别名：与 `/skill:<name>` 同一条路
            self.launch_skill(skill, text, app, dir.as_deref(), column, outcome);
        } else if crate::session_command(&text) {
            // 会话命令没有落地页形态：吃掉草稿，不发成提示词
            self.draft.take();
            self.field.touch();
        } else if app.has(caps::SESSIONS_CREATE) {
            self.launch(
                LaunchIntent::Prompt { text, brief: false },
                dir.as_deref(),
                app,
                column,
                outcome,
            );
        }
    }

    /// 技能触发的能力底线：建不出会话就没法挂技能，草稿留着
    fn launch_skill(
        &mut self,
        skill: String,
        text: String,
        app: &AppState,
        dir: Option<&Path>,
        column: WindowId,
        outcome: &mut Outcome,
    ) {
        let problem = if !app.has(caps::SESSIONS_CREATE) {
            Some(t("launchpad.unsupported"))
        } else if !app.has(caps::SKILLS_INVOKE) {
            Some(t("skill.unsupported"))
        } else {
            None
        };
        if let Some(problem) = problem {
            self.field.touch();
            outcome.reject(problem);
            return;
        }
        self.launch(
            LaunchIntent::Skill { skill, text },
            dir,
            app,
            column,
            outcome,
        );
    }

    /// 进入落地页：按入口时刻重掷一条提示语；列表多于一条时避开上一次。
    /// 底角的分支缓存一起丢掉，外部切了分支再回到本屏就是新的
    pub(crate) fn enter(&mut self, seed: u64) {
        self.invalidate_branch();
        let len = rikka_tui::tips::all().len();
        if len == 0 {
            self.tip = None;
            return;
        }
        self.tip = Some(pick_tip(seed, len, self.tip));
    }

    /// 底角分支缓存作废：外部切了分支或目录变化后重读 HEAD
    pub(crate) fn invalidate_branch(&mut self) {
        self.branch = None;
    }

    /// 底角目录所属仓库的当前分支；目录换过才重读一次
    fn branch_label(&mut self, dir: Option<&Path>) -> Option<String> {
        if let Some(cache) = &self.branch
            && cache.dir.as_deref() == dir
        {
            return cache.branch.clone();
        }
        let branch = dir.and_then(tui_fs::git::branch);
        self.branch = Some(BranchLabel {
            dir: dir.map(Path::to_path_buf),
            branch: branch.clone(),
        });
        branch
    }

    /// 下一次新建要用的目录：显式 cwd，没有就用进程 cwd
    pub(crate) fn effective_dir(&self) -> Option<PathBuf> {
        self.cwd.clone().or_else(|| std::env::current_dir().ok())
    }

    /// 目录对得上的待选分支
    pub(crate) fn branch_choice_for(&self, dir: Option<&Path>) -> Option<popups::BranchChoice> {
        let choice = self.branch_choice.as_ref()?;
        (dir.is_some_and(|dir| dir == choice.dir.as_path())).then(|| choice.clone())
    }

    /// 分支浮层落定：只记待选，发送时才落地
    pub(crate) fn set_branch_choice(&mut self, choice: popups::BranchChoice) {
        self.branch_choice = Some(choice);
    }

    /// 底角分支按钮的文案：待选与实际不一致时用目标分支 + `*`
    pub(crate) fn branch_button_label(
        &self,
        dir: Option<&Path>,
        actual: Option<String>,
    ) -> Option<String> {
        let Some(choice) = self.branch_choice_for(dir) else {
            return actual;
        };
        if self.choice_pending(&choice, dir, actual.as_deref()) {
            Some(format!("{}*", choice.display))
        } else {
            actual
        }
    }

    fn choice_pending(
        &self,
        choice: &popups::BranchChoice,
        dir: Option<&Path>,
        actual: Option<&str>,
    ) -> bool {
        match &choice.target {
            WorktreeChoice::Current => actual != Some(choice.local_name()),
            WorktreeChoice::Existing(path) => dir != Some(path.as_path()),
            WorktreeChoice::New => true,
        }
    }

    /// 本次发送要不要先落地分支
    fn branch_gate(&mut self, dir: Option<&Path>, app: &AppState) -> BranchGate {
        let Some(choice) = self.branch_choice_for(dir) else {
            return BranchGate::Plain;
        };
        if !app.has(caps::SESSIONS_CREATE) {
            return BranchGate::Plain;
        }
        let target = BranchTarget {
            branch: choice.branch.clone(),
            target: choice.target.clone(),
        };
        match &choice.target {
            WorktreeChoice::Current => {
                if self.branch_label(dir).as_deref() == Some(choice.local_name()) {
                    BranchGate::Plain
                } else {
                    BranchGate::Confirm(target)
                }
            }
            WorktreeChoice::Existing(_) | WorktreeChoice::New => BranchGate::Start(target),
        }
    }

    /// 首句的统一出口：按待选分支决定直接发、先确认还是按原逻辑
    fn launch(
        &mut self,
        intent: LaunchIntent,
        dir: Option<&Path>,
        app: &AppState,
        column: WindowId,
        outcome: &mut Outcome,
    ) {
        match self.branch_gate(dir, app) {
            BranchGate::Plain => self.emit(intent, None, column, outcome),
            BranchGate::Start(target) => self.emit(intent, Some(target), column, outcome),
            BranchGate::Confirm(target) => {
                let Some(choice) = self.branch_choice_for(dir) else {
                    return;
                };
                self.pending_branch_start = Some(PendingBranchStart {
                    column,
                    intent,
                    target,
                    cwd: self.cwd.clone(),
                });
                outcome.confirm(popups::ConfirmOverlay::branch_switch(&choice.display));
            }
        }
    }

    /// 取走草稿与预选并发出启动动作；`branch` 非空时记下原文供失败还原
    fn emit(
        &mut self,
        intent: LaunchIntent,
        branch: Option<BranchTarget>,
        column: WindowId,
        outcome: &mut Outcome,
    ) {
        let cwd = self.cwd.take();
        self.emit_at(intent, branch, column, cwd, outcome);
    }

    /// 目录已经定下的启动；确认路径传确认时的快照，别读结算那一刻的 cwd
    fn emit_at(
        &mut self,
        intent: LaunchIntent,
        branch: Option<BranchTarget>,
        column: WindowId,
        cwd: Option<PathBuf>,
        outcome: &mut Outcome,
    ) {
        if branch.is_some() {
            self.pending_raw = Some(self.draft.text().to_owned());
        }
        let (model, agent, effort) = take_selection(self);
        match intent {
            LaunchIntent::Prompt { text, brief } => {
                outcome.actions.push(UiAction::StartPrompt {
                    text,
                    brief,
                    cwd,
                    model,
                    agent,
                    effort,
                    branch,
                    column,
                });
            }
            LaunchIntent::Goal { args } => {
                outcome.actions.push(UiAction::StartGoal {
                    args,
                    cwd,
                    model,
                    agent,
                    effort,
                    branch,
                    column,
                });
            }
            LaunchIntent::Skill { skill, text } => {
                outcome.actions.push(UiAction::StartSkill {
                    skill,
                    text,
                    cwd,
                    model,
                    agent,
                    effort,
                    branch,
                    column,
                });
            }
        }
    }

    /// 确认框结算：批准才取草稿发动作，取消什么都不动
    pub(crate) fn settle_branch_start(&mut self, approve: bool, outcome: &mut Outcome) {
        let Some(pending) = self.pending_branch_start.take() else {
            return;
        };
        if !approve {
            return;
        }
        self.emit_at(
            pending.intent,
            Some(pending.target),
            pending.column,
            pending.cwd,
            outcome,
        );
    }

    /// 当前语言下的提示语；下标越界时退回第一条
    fn tip_text(&self) -> Option<&'static str> {
        let tips = rikka_tui::tips::all();
        tips.get(self.tip.unwrap_or(0))
            .or_else(|| tips.first())
            .copied()
    }
}

/// 入口时刻混成下标；列表多于一条时不与上一次重复
fn pick_tip(seed: u64, len: usize, previous: Option<usize>) -> usize {
    if len <= 1 {
        return 0;
    }
    let mut index = (mix(seed) % len as u64) as usize;
    if Some(index) == previous {
        index = (index + 1) % len;
    }
    index
}

/// splitmix64：入口毫秒数不会只落到相邻下标
fn mix(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9e37_79b9_7f4a_7c15);
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

pub struct LaunchpadNode<'a> {
    pub app: &'a AppState,
    pub layout: &'a LaunchpadLayout,
    /// 品牌区选中的阶段：主阶段、一级回退或字符串
    pub hero: HeroStage<'a>,
    /// 这一轮进入落地页选中的提示语
    pub tip: Option<&'a str>,
    pub draft: &'a Editor,
    pub selected: usize,
    pub selected_model: Option<&'a str>,
    pub selected_agent: Option<&'a str>,
    pub selected_effort: Option<&'a str>,
    /// 底角 cwd 按钮显示的工作目录；`None` 表示连进程 cwd 都取不到
    pub dir: Option<&'a Path>,
    /// 底角分支按钮的文案；`split_branch` 为真时单独成按钮
    pub branch: Option<&'a str>,
    /// 是否把目录与分支拆成两个按钮
    pub split_branch: bool,
    /// 指针下的命中区 id：模型 / agent 两行据此铺悬停底色
    pub hover: Option<&'a str>,
    pub theme: Theme,
    /// 列焦点：底栏提示行按它决定强弱，输入卡边框还要叠组件焦点
    pub focused: bool,
    /// 组件焦点：输入卡边框与最近会话标题只亮其中一个
    pub focus: LaunchpadFocus,
    pub scroll: &'a mut FieldScroll,
}

impl<'a> LaunchpadNode<'a> {
    pub fn build(self, cache: &mut TextCache) -> (Node<'static>, Option<TextPoint>) {
        let Self {
            app,
            layout,
            hero,
            tip,
            draft,
            selected,
            selected_model,
            selected_agent,
            selected_effort,
            dir,
            branch,
            split_branch,
            hover,
            theme,
            focused,
            focus,
            scroll,
        } = self;
        let content = layout.content;
        let create = app.has(caps::SESSIONS_CREATE);
        let mut stack = StackNode::new(Direction::Vertical);

        if layout.top > 0 {
            stack = stack.child(Constraint::Length(layout.top), Node::Empty);
        }
        stack = stack.child(
            Constraint::Length(layout.hero),
            hero_node(&hero, content.width, &theme),
        );
        stack = stack.child(Constraint::Length(1), tip_line(tip, content.width, &theme));
        if layout.tip_gap {
            stack = stack.child(Constraint::Length(1), Node::Empty);
        }

        let input_focused = focused && focus == LaunchpadFocus::Input;
        let spec = draft_field(draft)
            .with_focus(input_focused)
            .with_icon(FieldIcon {
                glyph: DRAFT_ICON,
                hit: LAUNCHPAD_SESSIONS,
                hover: hover == Some(LAUNCHPAD_SESSIONS),
            });
        let mut caret = None;
        let input = if create {
            let view = spec.view_scrolled(
                draft,
                Size::new(layout.input.width, layout.input.height),
                scroll,
                &theme,
                cache,
            );
            caret = Some(view.caret);
            Node::Stack(
                StackNode::new(Direction::Horizontal)
                    .justify(tui_render::Justify::Center)
                    .child(Constraint::Length(layout.input.width), view.node),
            )
        } else {
            centered(t("launchpad.unsupported"), theme.warning())
        };
        stack = stack.child(Constraint::Length(layout.input.height), input);

        if layout.model || layout.effort || layout.agent {
            stack = stack.child(
                Constraint::Length(1),
                picker_line(
                    app,
                    selected_model,
                    selected_agent,
                    selected_effort,
                    layout,
                    hover,
                    &theme,
                ),
            );
        }

        // 选中高亮只在列表真拿到焦点时画；未聚焦仍保留 ○，悬停高亮照旧
        let list_focused = focused && focus == LaunchpadFocus::Recent;
        let sessions = recent_list(app, list_focused.then_some(selected));
        let hover_recent = hover.and_then(|id| parse_row(id, "launch-session:"));
        if layout.recent > 0 && !sessions.is_empty() {
            // 标题就是列表的焦点指示：亮起时上下键与 Enter 归最近会话
            let header = if list_focused {
                theme.accent_bold()
            } else {
                theme.dim()
            };
            // 整块按最长一条居中、行内左对齐：块宽取可见行的显示宽度上限
            let shown = sessions.len().min(layout.recent);
            let block = sessions
                .iter()
                .take(shown)
                .map(|line| text::width(line))
                .max()
                .unwrap_or(0)
                .min(content.width);
            let left = content.width.saturating_sub(block) / 2;
            stack = stack.child(Constraint::Length(1), Node::Empty);
            stack = stack.child(
                Constraint::Length(1),
                centered(t("launchpad.recent"), header),
            );
            for (index, line) in sessions.iter().take(shown).enumerate() {
                let active =
                    list_focused && index == selected.min(sessions.len().saturating_sub(1));
                let style = if active { theme.accent() } else { theme.body() };
                // 选中只留标记与前景色；悬停提示不分局中人，选中行也要有反馈
                let fill = (hover_recent == Some(index)).then(|| theme.hover());
                stack = stack.child(
                    Constraint::Length(1),
                    recent_row(
                        line.clone(),
                        style,
                        format!("launch-session:{index}"),
                        fill,
                        left,
                        block,
                    ),
                );
            }
        }

        if layout.bottom > 0 {
            stack = stack.child(Constraint::Length(layout.bottom), Node::Empty);
        }

        let footer = corners(
            app,
            content.width,
            &theme,
            !focused,
            dir,
            branch,
            split_branch,
            hover,
        );
        stack = stack.child(Constraint::Length(1), footer);
        (Node::Stack(stack), caret)
    }
}

/// 整行居中的单行文本
fn centered<'a>(text: impl Into<String>, style: Style) -> Node<'a> {
    Node::Text(
        TextNode::styled(text, style)
            .wrap(WrapMode::NoWrap)
            .align(Align::Center),
    )
}

/// 品牌区下的单行提示：超宽以省略号收尾
fn tip_line<'a>(tip: Option<&str>, width: u16, theme: &Theme) -> Node<'a> {
    let line = tip.map_or_else(String::new, |tip| {
        format!("{}{tip}", t("launchpad.tip_prefix"))
    });
    centered(text::truncate(&line, width), theme.dim())
}

/// 品牌区按选中阶段出节点：整块按墨迹水平居中，并排对象在行内垂直居中
fn hero_node(stage: &HeroStage<'_>, width: u16, theme: &Theme) -> Node<'static> {
    match stage {
        HeroStage::Text(text) => {
            let text = text.unwrap_or_else(|| t("app.name")).to_owned();
            let line = TextNode::styled(text::truncate(&text, width), theme.accent_bold())
                .wrap(WrapMode::NoWrap)
                .align(Align::Center);
            Node::Area {
                rect: Rect::new(0, 0, width, 1),
                child: Box::new(Node::Text(line)),
            }
        }
        HeroStage::Single(item) => {
            let x = width.saturating_sub(item.ink_width()) / 2;
            let x = x.saturating_sub(item.ink.0);
            Node::Area {
                rect: Rect::new(0, 0, width, item.cells.1),
                child: Box::new(node::layers(hero_item_layers(item, x, 0, theme))),
            }
        }
        HeroStage::Pair { left, right } => {
            let rows = left.cells.1.max(right.cells.1);
            let ink_total = left
                .ink_width()
                .saturating_add(HERO_GAP)
                .saturating_add(right.ink_width());
            let ink_x = width.saturating_sub(ink_total) / 2;
            let left_x = ink_x.saturating_sub(left.ink.0);
            let right_x = ink_x
                .saturating_add(left.ink_width())
                .saturating_add(HERO_GAP)
                .saturating_sub(right.ink.0);
            let mut layers =
                hero_item_layers(left, left_x, rows.saturating_sub(left.cells.1) / 2, theme);
            layers.extend(hero_item_layers(
                right,
                right_x,
                rows.saturating_sub(right.cells.1) / 2,
                theme,
            ));
            Node::Area {
                rect: Rect::new(0, 0, width, rows),
                child: Box::new(node::layers(layers)),
            }
        }
    }
}

/// 品牌对象落到固定矩形：字符画逐行、真图片登记终端放置、半块转彩色文本
fn hero_item_layers(item: &HeroItem<'_>, x: u16, y: u16, theme: &Theme) -> Vec<Node<'static>> {
    match &item.content {
        HeroContent::Art(lines) => lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let offset = u16::try_from(index).unwrap_or(u16::MAX);
                node::text(
                    Rect::new(x, y.saturating_add(offset), item.cells.0, 1),
                    TextNode::styled(*line, theme.accent_bold()).wrap(WrapMode::NoWrap),
                )
            })
            .collect(),
        #[cfg(feature = "media")]
        HeroContent::Image { surface, slot } => {
            let id = format!("{LOGO_PLACEMENT_PREFIX}{slot}");
            let image = ImageNode::pixels(
                id,
                Arc::clone(surface),
                None,
                ImageQuality::Photo,
                ImageClass::Photo,
                item.cells.0,
                item.cells.1,
            );
            vec![Node::Area {
                rect: Rect::new(x, y, item.cells.0, item.cells.1),
                child: Box::new(Node::Image(image)),
            }]
        }
        #[cfg(feature = "media")]
        HeroContent::Halfblocks { surface, .. } => vec![Node::Area {
            rect: Rect::new(x, y, item.cells.0, item.cells.1),
            child: Box::new(Node::Text(halfblock_node(surface, theme))),
        }],
    }
}

fn model_label(app: &AppState, selected: Option<&str>) -> String {
    if let Some(id) = selected {
        if let Some(model) = app.models.iter().find(|model| model.id == id) {
            return model.label.clone();
        }
        return id.to_owned();
    }
    if let Some(default) = app.models.iter().find(|model| model.is_default) {
        return default.label.clone();
    }
    t("launchpad.model_auto").to_owned()
}

fn agent_label(app: &AppState, selected: Option<&str>) -> String {
    if let Some(id) = selected {
        if let Some(agent) = app.agents.iter().find(|agent| agent.id == id) {
            return agent.label.clone();
        }
        return id.to_owned();
    }
    if let Some(default) = app.agents.iter().find(|agent| agent.is_default) {
        return default.label.clone();
    }
    t("launchpad.agent_auto").to_owned()
}

/// 模型、思考等级与 Agent 同一行：外框收成输入卡宽度，模型贴左沿、Agent 贴右沿。
/// 等级段只在显式选过时出现，夹在模型与 Agent 之间
fn picker_line(
    app: &AppState,
    selected_model: Option<&str>,
    selected_agent: Option<&str>,
    selected_effort: Option<&str>,
    layout: &LaunchpadLayout,
    hover: Option<&str>,
    theme: &Theme,
) -> Node<'static> {
    let mut line = StackNode::new(Direction::Horizontal);
    if layout.model {
        let button = Button::new(
            "launch-model",
            model_label(app, selected_model),
            crate::theme::model_style(*theme),
        );
        let width = button.width().min(layout.input.width);
        line = line.child(
            Constraint::Length(width),
            Node::Custom(Box::new(ButtonNode::new(
                button,
                Align::Left,
                hover,
                *theme,
            ))),
        );
    }
    if layout.effort
        && let Some(effort) = selected_effort
    {
        let button = Button::new(
            "launch-effort",
            format!(" · {}", effort_label(effort)),
            effort_style(*theme, effort),
        );
        let width = button.width().min(layout.input.width);
        line = line.child(
            Constraint::Length(width),
            Node::Custom(Box::new(ButtonNode::new(
                button,
                Align::Left,
                hover,
                *theme,
            ))),
        );
    }
    if layout.agent {
        let button = Button::new(
            "launch-agent",
            agent_label(app, selected_agent),
            theme.dim(),
        );
        line = line.child(
            Constraint::Fill(1),
            Node::Custom(Box::new(ButtonNode::new(
                button,
                Align::Right,
                hover,
                *theme,
            ))),
        );
    } else {
        line = line.child(Constraint::Fill(1), Node::Empty);
    }
    Node::Stack(
        StackNode::new(Direction::Horizontal)
            .justify(tui_render::Justify::Center)
            .child(Constraint::Length(layout.input.width), Node::Stack(line)),
    )
}

/// 最近会话一行：文本在块内左对齐；底色与命中区同样取块宽，右边缘才齐
fn recent_row(
    text: String,
    style: Style,
    id: String,
    fill: Option<Style>,
    left: u16,
    block: u16,
) -> Node<'static> {
    let rect = Rect::new(left, 0, block, 1);
    let mut layers = Vec::new();
    if let Some(fill) = fill {
        layers.push(node::fill(rect, fill));
    }
    layers.push(node::text(
        rect,
        TextNode::styled(text::truncate(&text, block), style).wrap(WrapMode::NoWrap),
    ));
    layers.push(node::hit(rect, id));
    node::layers(layers)
}

fn recent_list(app: &AppState, selected: Option<usize>) -> Vec<String> {
    let mut sessions: Vec<_> = app.sessions.iter().collect();
    sessions.sort_by_key(|entry| std::cmp::Reverse(entry.meta.updated_at_ms));
    sessions
        .into_iter()
        .take(RECENT_LIMIT)
        .enumerate()
        .map(|(index, entry)| {
            let marker = if selected == Some(index) {
                "●"
            } else {
                "○"
            };
            format!(
                "{marker} {} · {} · {}",
                entry.meta.id,
                entry.meta.title,
                t(status_key(entry.meta.status))
            )
        })
        .collect()
}

/// 底角：左侧目录/分支按钮，右侧适配器名与版本
#[allow(clippy::too_many_arguments)]
fn corners(
    app: &AppState,
    width: u16,
    theme: &Theme,
    faint: bool,
    dir: Option<&Path>,
    branch: Option<&str>,
    split: bool,
    hover: Option<&str>,
) -> Node<'static> {
    let style = if faint { theme.faint() } else { theme.dim() };
    let version = format!("{} {} ", app.adapter.name, app.adapter.version);
    let version_width = text::width(&version).min(width);
    let version_x = width.saturating_sub(version_width);
    // 行首留一列外边距；按钮的文案与命中区都不越到版本号上
    let room = version_x.saturating_sub(1);
    let mut layers = vec![node::text(
        Rect::new(0, 0, width, 1),
        TextNode::styled(version, style)
            .wrap(WrapMode::NoWrap)
            .align(Align::Right),
    )];
    if split && let Some(branch) = branch {
        // 分支靠右留整段，目录先截；两段各自是按钮，中间的冒号不属于任何一方
        let branch = text::truncate(branch, room);
        let branch_width = text::width(&branch);
        let dir_text = text::truncate(
            &dir_name(dir),
            room.saturating_sub(branch_width).saturating_sub(1),
        );
        let dir_width = text::width(&dir_text);
        let branch_x = if dir_width > 0 {
            let button = Button::new("launch-cwd", dir_text, style);
            layers.push(Node::Area {
                rect: Rect::new(1, 0, dir_width, 1),
                child: Box::new(rikka_tui::button::node(button, Align::Left, hover, *theme)),
            });
            layers.push(node::text(
                Rect::new(1 + dir_width, 0, 1, 1),
                TextNode::styled(":", style),
            ));
            1 + dir_width + 1
        } else {
            1
        };
        if branch_width > 0 {
            let button = Button::new("launch-branch", branch, style);
            layers.push(Node::Area {
                rect: Rect::new(branch_x, 0, branch_width, 1),
                child: Box::new(rikka_tui::button::node(button, Align::Left, hover, *theme)),
            });
        }
    } else {
        let label = text::truncate(&cwd_label(dir, branch), room);
        let cwd = Button::new("launch-cwd", label, style);
        let cwd_width = cwd.width().min(room);
        if cwd_width > 0 {
            layers.push(Node::Area {
                rect: Rect::new(1, 0, cwd_width, 1),
                child: Box::new(rikka_tui::button::node(cwd, Align::Left, hover, *theme)),
            });
        }
    }
    node::layers(layers)
}

/// 目录末段；没有末段时显示全路径
fn dir_name(dir: Option<&Path>) -> String {
    let Some(path) = dir else {
        return "-".to_owned();
    };
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// 单按钮文案：目录末段，没有末段时显示全路径；目录在仓库里再接 `:分支名`
fn cwd_label(dir: Option<&Path>, branch: Option<&str>) -> String {
    let name = dir_name(dir);
    match branch {
        Some(branch) => format!("{name}:{branch}"),
        None => name,
    }
}

/// 草稿里的上下移动：先在软换行里走视觉行，走到首/末行再把焦点交给
/// 最近会话；扩选留在草稿里，选中区不能整体跳到列表
fn move_vertical(
    state: &mut LaunchpadView,
    app: &AppState,
    up: bool,
    extend: bool,
    cache: &mut TextCache,
) {
    let spec = draft_field(&state.draft);
    if let Some(offset) = state.field.visual_move(&spec, &state.draft, up, cache) {
        state.draft.move_to(offset, extend);
    } else if !extend {
        state.focus_recent_at_edge(app, up);
    }
}

pub fn handle(
    state: &mut LaunchpadView,
    app: &AppState,
    column: WindowId,
    kernels: &[KernelEntry],
    effects: &[crate::Effect],
    cache: &mut TextCache,
) -> Outcome {
    let mut outcome = Outcome::default();
    for effect in effects {
        match effect {
            crate::Effect::Action(Action::SendPrompt) => {
                // 两个组件的确认目标不同：列表焦点进选中会话，输入卡焦点发草稿
                state.submit(app, column, kernels, &mut outcome);
            }
            crate::Effect::Action(Action::Escape) => {
                // 列表焦点先退回输入卡，草稿留给下一次 Esc
                if state.focus == LaunchpadFocus::Recent {
                    state.focus_input();
                    continue;
                }
                state.cursor.clear_hover();
                if !state.draft.is_empty() {
                    state.draft.clear();
                    state.field.touch();
                }
            }
            crate::Effect::Action(Action::OpenModel) => {
                outcome.actions.push(UiAction::OpenModel { query: None })
            }
            crate::Effect::Action(Action::OpenAgents) => {
                outcome.actions.push(UiAction::OpenAgents { query: None })
            }
            // 权限档位只属于会话；落地页收到入口只提示需要会话
            crate::Effect::Action(Action::OpenPermission) => outcome
                .actions
                .push(UiAction::OpenPermission { query: None }),
            crate::Effect::Action(Action::OpenEffort) => {
                outcome.actions.push(UiAction::OpenEffort { query: None })
            }
            crate::Effect::Action(Action::CycleAgent) => {
                if let Some(id) = crate::next_agent_id(&app.agents, state.selected_agent.as_deref())
                {
                    state.selected_agent = Some(id.to_owned());
                }
            }
            crate::Effect::Key(key) => {
                handle_key(state, app, kernels, *key, &mut outcome, cache);
            }
            crate::Effect::Hit { id, count, .. } => {
                state.cursor.clear_hover();
                let sessions = app.sessions.len().min(RECENT_LIMIT);
                if id == LAUNCHPAD_SESSIONS {
                    outcome.open(Screen::Sessions);
                } else if id == "launch-cwd" {
                    outcome.actions.push(UiAction::OpenCwdPicker {
                        start: state.cwd.clone(),
                    });
                } else if id == "launch-branch" {
                    if let Some(dir) = state.effective_dir() {
                        outcome.actions.push(UiAction::OpenBranches { dir });
                    }
                } else if id == "launch-model" {
                    outcome.actions.push(UiAction::OpenModel { query: None });
                } else if id == "launch-agent" {
                    outcome.actions.push(UiAction::OpenAgents { query: None });
                } else if id == "launch-effort" {
                    outcome.actions.push(UiAction::OpenEffort { query: None });
                } else if let Some((index, entered)) = click_row(
                    &mut state.cursor,
                    id,
                    "launch-session:",
                    sessions,
                    *count,
                    ClickEntry::Single,
                ) {
                    state.focus_recent(app);
                    if entered && let Some(id) = selected_session(app, index) {
                        outcome.open_pushing(Screen::Chat(id));
                    }
                }
            }
            crate::Effect::Action(Action::Edit(command)) => {
                // 列表焦点不收编辑命令：Ctrl+A 这类全局绑定也不能改到草稿
                if state.focus != LaunchpadFocus::Input {
                    continue;
                }
                // 纵向移动走软换行几何；走到首/末行就把焦点交给最近会话
                let visual = match command {
                    EditCommand::Move {
                        motion: Motion::VisualUp,
                        extend,
                    } => Some((true, *extend)),
                    EditCommand::Move {
                        motion: Motion::VisualDown,
                        extend,
                    } => Some((false, *extend)),
                    _ => None,
                };
                if let Some((up, extend)) = visual {
                    move_vertical(state, app, up, extend, cache);
                } else {
                    // 剪切与 Ctrl+C 同一条出口：剪下来的文本交给前端写剪贴板
                    let cut = cut_text(command, &state.draft);
                    state.draft.apply(command.clone());
                    state.field.touch();
                    if let Some(text) = cut {
                        outcome.actions.push(UiAction::Copy(text));
                    }
                }
            }
            crate::Effect::Action(_) => {}
            crate::Effect::Caret { point, .. } if point.region == LAUNCHPAD_DRAFT_ID => {
                // 点到输入卡就先把焦点切回来，再落点；列表焦点时也走这条
                state.focus_input();
                let target = CaretTarget {
                    region: LAUNCHPAD_DRAFT_ID,
                    window: draft_field(&state.draft).window(),
                    len: state.draft.text().len(),
                };
                if apply_edit(effect, &mut state.draft, Some(target)) {
                    state.field.touch();
                }
            }
            crate::Effect::Paste(_) => {
                if state.focus != LaunchpadFocus::Input {
                    continue;
                }
                let target = CaretTarget {
                    region: LAUNCHPAD_DRAFT_ID,
                    window: draft_field(&state.draft).window(),
                    len: state.draft.text().len(),
                };
                if apply_edit(effect, &mut state.draft, Some(target)) {
                    state.cursor.clear_hover();
                    state.field.touch();
                }
            }
            crate::Effect::Hover(target) => {
                hover_session(&mut state.cursor, target, app);
            }
            // 别的输入位的落点不归落地页：点空白与列标题都不改焦点
            crate::Effect::Caret { .. } => {}
            crate::Effect::CopyText(text) => outcome.actions.push(UiAction::Copy(text.clone())),
            crate::Effect::CopyRefused(_) | crate::Effect::SelectionChanged => {}
            crate::Effect::CopyFocus => {}
            crate::Effect::Scroll { point, lines, .. } => {
                let spec = draft_field(&state.draft);
                state
                    .field
                    .scroll_input(*point, *lines, &spec, &state.draft, cache);
            }
            crate::Effect::Drag { region, edge } => {
                state.field.handle_drag(region, LAUNCHPAD_DRAFT_ID, *edge);
            }
            crate::Effect::Focus(false) => {
                state.field.drag = None;
            }
            crate::Effect::ControlC
            | crate::Effect::Mouse(_)
            | crate::Effect::Press { .. }
            | crate::Effect::SelectionDrag { .. }
            | crate::Effect::Focus(true)
            | crate::Effect::Resize { .. }
            | crate::Effect::DragOver { .. }
            | crate::Effect::Drop { .. }
            | crate::Effect::DragCancel => {}
        }
    }
    outcome
}

/// 落地页能发首句：能建会话，也能发提示词
fn can_start(app: &AppState) -> bool {
    app.has(caps::SESSIONS_CREATE) && action_available(&app.resolved, &Action::SendPrompt)
}

/// 裸 `/skill`：没有会话，列举用目录级目录；进入时重取一次，旧列表先顶上
fn open_skills(state: &mut LaunchpadView, app: &AppState, outcome: &mut Outcome) {
    if !app.has(caps::SKILLS_LIST) {
        state.draft.take();
        state.field.touch();
        outcome.reject(t("skill.unsupported"));
        return;
    }
    let cwd = launchpad_cwd(state);
    state.draft.take();
    state.field.touch();
    outcome.overlay(None, Box::new(popups::open_skills()));
    outcome.actions.push(UiAction::RefreshDirSkills { cwd });
}

/// 落地页下一次新建会用的目录：底角选中的，没有就用程序 cwd
pub(crate) fn launchpad_cwd(state: &LaunchpadView) -> Option<String> {
    state
        .cwd
        .clone()
        .or_else(|| std::env::current_dir().ok())
        .map(|path| path.to_string_lossy().into_owned())
}

/// 取走一次新建要用的预选与草稿：首句与 `/goal` 共用；目录由调用方定
fn take_selection(state: &mut LaunchpadView) -> (Option<String>, Option<String>, Option<String>) {
    let model = state.selected_model.clone();
    let agent = state.selected_agent.clone();
    let effort = state.selected_effort.clone();
    state.draft.take();
    state.field.touch();
    (model, agent, effort)
}

/// 行首敲 `/` 时把命令列表压进浮层栈；落地页没有会话，会话级命令不在候选里，
/// `/goal` 只留设定形态。技能不在会话里，用目录级目录顶上。
/// 候选随草稿重算由 `sync` 负责，这里只负责第一次打开
fn open_completion(
    state: &LaunchpadView,
    app: &AppState,
    kernels: &[KernelEntry],
    outcome: &mut Outcome,
) {
    let dir_skills = app.dir_skills.skills.as_slice();
    if let Some(completion) =
        popups::open_commands(&state.draft, &app.resolved, None, dir_skills, kernels)
    {
        outcome.overlay(None, Box::new(completion));
    }
}

/// 悬停只改高亮，不动选中；指针离开就清掉
fn hover_session(cursor: &mut ListCursor, target: &Option<String>, app: &AppState) -> bool {
    let len = app.sessions.len().min(RECENT_LIMIT);
    cursor.set_hover(hover_row(target.as_deref(), "launch-session:", len), len)
}

fn handle_key(
    state: &mut LaunchpadView,
    app: &AppState,
    kernels: &[KernelEntry],
    key: tui_input::KeyEvent,
    outcome: &mut Outcome,
    cache: &mut TextCache,
) {
    if crate::global_navigation(key, outcome) {
        return;
    }
    // Tab 只换焦点：输入卡 ⇄ 最近会话；列表画不出来时留在输入卡
    if key.code == KeyCode::Tab && !key.modifiers.ctrl && !key.modifiers.alt {
        if state.focus == LaunchpadFocus::Input {
            state.focus_recent(app);
        } else {
            state.focus_input();
        }
        return;
    }
    // 列表焦点：纵向键动选中；敲字符先把焦点交回草稿，字符不被吞掉
    if state.focus == LaunchpadFocus::Recent {
        match key.code {
            KeyCode::Up | KeyCode::Down => {
                let count = app.sessions.len().min(RECENT_LIMIT);
                let delta = if key.code == KeyCode::Up { -1 } else { 1 };
                state.cursor.move_selection(delta, count);
            }
            KeyCode::Char(_) if !key.modifiers.ctrl && !key.modifiers.alt => {
                state.focus_input();
                if apply_edit(&crate::Effect::Key(key), &mut state.draft, None) {
                    open_completion(state, app, kernels, outcome);
                    state.field.touch();
                }
            }
            _ => {}
        }
        return;
    }
    // 纵向移动没走键位表；按软换行的视觉行上下走，首/末行交给最近会话
    if matches!(key.code, KeyCode::Up | KeyCode::Down) && !key.modifiers.ctrl && !key.modifiers.alt
    {
        move_vertical(
            state,
            app,
            key.code == KeyCode::Up,
            key.modifiers.shift,
            cache,
        );
        return;
    }
    // 键位表通常已把 Insert 映成 ToggleReplace；直接送进来的裸按键也照办
    if matches!(key.code, KeyCode::Insert) && !key.modifiers.ctrl && !key.modifiers.alt {
        state.draft.apply(EditCommand::ToggleReplace);
        state.field.touch();
        return;
    }
    if apply_edit(&crate::Effect::Key(key), &mut state.draft, None) {
        // 敲下字符就试着弹命令列表：判据与对话屏共用，光标不在 `/` 后时什么也不做
        if matches!(key.code, KeyCode::Char(_)) {
            open_completion(state, app, kernels, outcome);
        }
        state.field.touch();
    }
}

fn selected_session(app: &AppState, index: usize) -> Option<tui_model::SessionId> {
    let mut sessions: Vec<_> = app.sessions.iter().collect();
    sessions.sort_by_key(|entry| std::cmp::Reverse(entry.meta.updated_at_ms));
    sessions.get(index).map(|entry| entry.meta.id.clone())
}

/// 最近会话条数不会超过 [`RECENT_LIMIT`]；选中索引在数据变化后仍要收敛
pub fn clamp_selection(state: &mut LaunchpadView, app: &AppState) {
    state.cursor.clamp(app.sessions.len().min(RECENT_LIMIT));
    if let Some(id) = &state.selected_model
        && !app.models.iter().any(|model| &model.id == id)
    {
        state.selected_model = None;
    }
    if let Some(id) = &state.selected_agent
        && !app.agents.iter().any(|agent| &agent.id == id)
    {
        state.selected_agent = None;
    }
}

/// 悬停行优先于键盘选中行；两者都收敛到最近会话的前三条
pub fn effective_selection(state: &LaunchpadView) -> usize {
    state.cursor.selected()
}

impl View for LaunchpadView {
    fn handle(&mut self, cx: &Cx<'_>, msg: &crate::Effect, cache: &mut TextCache) -> Outcome {
        handle(
            self,
            cx.app,
            cx.column,
            cx.kernels,
            std::slice::from_ref(msg),
            cache,
        )
    }

    fn render(&mut self, cx: &Cx<'_>, area: Rect, cache: &mut TextCache) -> Surface {
        view::render_launchpad(self, cx, area, cache)
    }

    fn text_focus(&self) -> Option<TextFocus<'_>> {
        (self.focus == LaunchpadFocus::Input).then(|| TextFocus {
            region: std::borrow::Cow::Borrowed(LAUNCHPAD_DRAFT_ID),
            editor: &self.draft,
            window: draft_field(&self.draft).window(),
        })
    }

    fn edit(&mut self, edit: FocusEdit) -> bool {
        let changed = edit.apply(&mut self.draft);
        if changed {
            self.field.touch();
        }
        changed
    }

    fn route(&self) -> ViewRoute {
        // 输入卡是编辑位，最近会话是列表：两者的键位与 caret 完全不同
        match self.focus {
            LaunchpadFocus::Input => ViewRoute::EDITING,
            LaunchpadFocus::Recent => ViewRoute::NONE,
        }
    }

    fn claims(&self, app: &tui_shell::AppState, key: tui_input::KeyEvent) -> bool {
        claims(self, app, key)
    }

    fn shortcuts(&self, app: &tui_shell::AppState) -> Vec<crate::shortcuts::Entry> {
        sheet_entries(self, app)
    }
}

/// 这个键是不是本屏的语义动作键：速查面板与同源断言问它，分派仍走 `handle`
fn claims(state: &LaunchpadView, app: &AppState, key: tui_input::KeyEvent) -> bool {
    if key.modifiers.ctrl || key.modifiers.alt {
        return false;
    }
    if key.code == KeyCode::Tab {
        return state.recent_visible && !app.sessions.is_empty();
    }
    match state.focus {
        LaunchpadFocus::Input => matches!(key.code, KeyCode::Insert),
        LaunchpadFocus::Recent => matches!(
            key.code,
            KeyCode::Up | KeyCode::Down | KeyCode::Enter | KeyCode::Esc
        ),
    }
}

/// 面板里的条目：跟着焦点换，两个组件各自列出自己接的键
fn sheet_entries(state: &LaunchpadView, app: &AppState) -> Vec<crate::shortcuts::Entry> {
    use crate::shortcuts::Entry;
    let mut entries = Vec::new();
    if state.recent_visible && !app.sessions.is_empty() {
        entries.push(Entry::key(KeyCode::Tab, t("shortcut.focus").to_owned()));
    }
    match state.focus {
        LaunchpadFocus::Input => entries.push(Entry::key(
            KeyCode::Insert,
            t("shortcut.overwrite").to_owned(),
        )),
        LaunchpadFocus::Recent => {
            entries.push(Entry::new(
                vec![
                    Chord::new(KeyCode::Up, Modifiers::NONE),
                    Chord::new(KeyCode::Down, Modifiers::NONE),
                ],
                t("shortcut.move").to_owned(),
            ));
            entries.push(Entry::key(KeyCode::Enter, t("shortcut.open").to_owned()));
            entries.push(Entry::key(
                KeyCode::Esc,
                t("shortcut.focus_input").to_owned(),
            ));
        }
    }
    entries
}

#[cfg(test)]
mod tests {
    use super::{LaunchpadView, pick_tip};

    #[test]
    fn tip_pick_is_stable_and_avoids_the_previous_entry() {
        assert_eq!(pick_tip(7, 1, None), 0);
        for seed in [0, 1, 17, u64::MAX] {
            let first = pick_tip(seed, 5, None);
            assert_eq!(pick_tip(seed, 5, None), first, "同一入口时刻结果可复现");
            assert_ne!(pick_tip(seed, 5, Some(first)), first, "相邻两次不重复");
        }
    }

    #[test]
    fn entering_the_launchpad_rereads_the_branch() {
        let repo = tempfile::tempdir().unwrap();
        let git = repo.path().join(".git");
        std::fs::create_dir(&git).unwrap();
        std::fs::write(git.join("HEAD"), "ref: refs/heads/old\n").unwrap();
        let mut view = LaunchpadView::default();
        assert_eq!(view.branch_label(Some(repo.path())).as_deref(), Some("old"));
        std::fs::write(git.join("HEAD"), "ref: refs/heads/new\n").unwrap();
        assert_eq!(
            view.branch_label(Some(repo.path())).as_deref(),
            Some("old"),
            "同一个目录不重读"
        );
        view.enter(0);
        assert_eq!(view.branch_label(Some(repo.path())).as_deref(), Some("new"));
    }
}
