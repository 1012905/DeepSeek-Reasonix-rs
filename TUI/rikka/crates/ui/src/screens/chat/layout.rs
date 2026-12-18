//! 对话屏的高度阶梯：输入卡、状态行、运行指示、待办与 pill 谁先让位
//!
//! 输入簇的固定开销是输入卡 3 行 + 状态 1 行，贴底时正文与提示簇之间再隔一行，
//! 运行指示与待办贴住输入卡；滚离底部后这一行让给 pill，pill 同样贴住输入卡。
//! 目标芯片跟着状态行走，不占独立行。矮屏按固定顺序先撤装饰，输入卡永不被挤出。
//! 这里只产出高度与开关，具体摆放由渲染树完成

use crate::layout::{GUTTER_MIN_WIDTH, content_rect};
use tui_render::Rect;

pub const INPUT_MIN_ROWS: u16 = 3;
pub const INPUT_MAX_ROWS: u16 = 10;
pub const TRANSCRIPT_MIN_ROWS: u16 = 6;

#[derive(Debug, Clone, Copy)]
pub struct ChatInputs {
    pub draft_rows: u16,
    pub working: bool,
    pub todos: usize,
    pub scrolled_up: bool,
    /// 请求面板想要的行数：在时输入卡与状态行整簇让位，只保留 gap
    pub request: Option<u16>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChatLayout {
    pub content: Rect,
    pub transcript_rows: u16,
    pub gutter: bool,
    pub pill: bool,
    /// 提示行：运行指示独占，谁在就占一行
    pub hints: bool,
    /// 运行指示画在提示行左侧
    pub working: bool,
    pub todos: u16,
    pub gap: bool,
    pub input_rows: u16,
    pub status: bool,
}

pub fn solve_chat(width: u16, height: u16, input: ChatInputs) -> ChatLayout {
    let content = content_rect(width, height);
    if let Some(rows) = input.request {
        // 面板接管底部：输入卡、状态行、pill、运行指示与待办全撤，只保留 gap
        let panel = rows.min(content.height);
        let gap_rows = u16::from(content.height >= 10 && content.height > panel);
        return ChatLayout {
            content,
            transcript_rows: content
                .height
                .saturating_sub(panel)
                .saturating_sub(gap_rows),
            gutter: content.width >= GUTTER_MIN_WIDTH,
            pill: false,
            hints: false,
            working: false,
            todos: 0,
            gap: gap_rows > 0,
            input_rows: 0,
            status: false,
        };
    }
    let mut input_rows = input
        .draft_rows
        .saturating_add(2)
        .clamp(INPUT_MIN_ROWS, INPUT_MAX_ROWS);
    let mut status_rows = u16::from(content.height >= 10);
    // 贴底时正文与提示簇之间留这一行，提示簇贴住输入卡；滚离底部时让给 pill
    let mut gap_rows = u16::from(content.height >= 10 && !input.scrolled_up);
    let mut hint_rows = u16::from(input.working && content.height >= 22);
    let mut todo_rows = if input.todos > 0 && content.height >= 26 {
        u16::try_from(input.todos.min(3)).unwrap_or(1)
    } else {
        0
    };
    let mut pill_rows = u16::from(input.scrolled_up && content.height >= 18);

    for _ in 0..8 {
        let bottom = input_rows
            .saturating_add(status_rows)
            .saturating_add(hint_rows)
            .saturating_add(todo_rows)
            .saturating_add(pill_rows)
            .saturating_add(gap_rows);
        if content.height.saturating_sub(bottom) >= TRANSCRIPT_MIN_ROWS {
            break;
        }
        if pill_rows > 0 {
            pill_rows = 0;
        } else if hint_rows > 0 {
            hint_rows = 0;
        } else if todo_rows > 0 {
            todo_rows = 0;
        } else if input_rows > INPUT_MIN_ROWS {
            input_rows = INPUT_MIN_ROWS;
        } else if gap_rows > 0 {
            gap_rows = 0;
        } else if status_rows > 0 {
            // 终端矮到连输入与状态都放不下时，保留输入，状态让位
            status_rows = 0;
        } else {
            break;
        }
    }

    let bottom = input_rows
        .saturating_add(status_rows)
        .saturating_add(hint_rows)
        .saturating_add(todo_rows)
        .saturating_add(pill_rows)
        .saturating_add(gap_rows);

    ChatLayout {
        content,
        transcript_rows: content.height.saturating_sub(bottom),
        gutter: content.width >= GUTTER_MIN_WIDTH,
        pill: pill_rows > 0,
        hints: hint_rows > 0,
        working: hint_rows > 0 && input.working,
        todos: todo_rows,
        gap: gap_rows > 0,
        input_rows,
        status: status_rows > 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fullscreen(draft_rows: u16, working: bool, todos: usize, scrolled_up: bool) -> ChatInputs {
        ChatInputs {
            draft_rows,
            working,
            todos,
            scrolled_up,
            request: None,
        }
    }

    #[test]
    fn tall_screen_keeps_all_chrome() {
        let layout = solve_chat(120, 32, fullscreen(1, true, 2, true));
        assert!(layout.pill);
        assert!(layout.hints);
        assert!(layout.working);
        assert_eq!(layout.todos, 2);
        assert!(!layout.gap);
        assert!(layout.status);
        assert!(layout.gutter);
        assert!(layout.transcript_rows >= TRANSCRIPT_MIN_ROWS);
    }

    #[test]
    fn bottom_leaves_one_blank_row_above_input() {
        let layout = solve_chat(120, 32, fullscreen(1, false, 0, false));
        assert!(!layout.pill);
        assert!(layout.gap);
    }

    #[test]
    fn short_screen_drops_pill_and_working_before_input() {
        let layout = solve_chat(80, 16, fullscreen(1, true, 2, true));
        assert!(!layout.pill);
        assert!(!layout.hints);
        assert!(!layout.working);
        assert_eq!(layout.input_rows, INPUT_MIN_ROWS);
        assert!(layout.transcript_rows >= TRANSCRIPT_MIN_ROWS);
    }

    #[test]
    fn narrow_screen_drops_the_gutter() {
        let layout = solve_chat(50, 24, fullscreen(1, false, 0, false));
        assert!(!layout.gutter);
    }

    #[test]
    fn long_draft_caps_input_height() {
        let layout = solve_chat(120, 40, fullscreen(20, false, 0, false));
        assert_eq!(layout.input_rows, INPUT_MAX_ROWS);
    }

    /// 目标芯片跟着状态行走：提示行只认运行指示，状态行比它和待办都活得久
    #[test]
    fn the_status_row_outlives_the_hint_row_and_the_todos() {
        // 24 行终端：内容 22 行，提示行站得住；待办要 26 行才出现
        let layout = solve_chat(120, 24, fullscreen(1, true, 1, false));
        assert!(layout.hints && layout.working);
        assert_eq!(layout.todos, 0);
        // 18 行终端：内容 16 行，提示行与待办都撤，状态行还在
        let short = solve_chat(120, 18, fullscreen(1, true, 1, false));
        assert!(!short.hints);
        assert_eq!(short.todos, 0);
        assert!(short.status);
    }

    #[test]
    fn a_request_panel_takes_the_bottom_and_leaves_only_the_gap() {
        let layout = solve_chat(
            120,
            30,
            ChatInputs {
                draft_rows: 3,
                working: true,
                todos: 2,
                scrolled_up: true,
                request: Some(8),
            },
        );
        assert_eq!(layout.input_rows, 0, "输入卡整块让位");
        assert!(!layout.status, "状态行也撤");
        assert!(!layout.pill && !layout.hints, "装饰一律不画");
        assert_eq!(layout.todos, 0);
        assert!(layout.gap, "正文与面板之间保留 gap");
        assert_eq!(layout.transcript_rows, layout.content.height - 8 - 1);
    }
}
