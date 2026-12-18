//! 思考块：标题带耗时，正文可展开；折叠态只留固定行数的流式预览
//!
//! 与工具卡同一套卡片规则：折叠态不铺底色，指针落在整块上才亮；展开态常驻底色，
//! 读长推理时不会忽隐忽现。标题、预览与展开正文共用一个命中键，点整块任意一行
//! 都切换同一块；正文为空时没有第二态，只按整块亮悬停

use tui_render::{Style, TextNode, TextSpan, WrapMode};
use tui_shell::TurnStatus;

use crate::i18n::t;
use rikka_tui::text::{ELLIPSIS, tail, truncate, width};

use super::card::Card;
use super::note::{NOTE_BODY_INDENT, NOTE_INDENT};
use super::{ItemCtx, RowBuilder};
use crate::format::duration_suffix;

/// 折叠态流式预览的固定行数：块高不随 token 波动
const THINKING_PREVIEW_ROWS: usize = 3;
const THINKING_BAR_WIDTH: u16 = 2;

impl RowBuilder<'_> {
    pub(super) fn thinking(
        &mut self,
        ctx: &ItemCtx<'_>,
        text: &str,
        segment: &str,
        elapsed_ms: Option<u64>,
    ) {
        let key = format!("think:{segment}");
        let hit = format!("thinking:{key}");
        // 正文为空时展开不出新东西：不登记卡级点击，悬停仍按整块点亮
        let expandable = !text.trim().is_empty();
        let open = expandable && ctx.expanded.contains(&key);
        // 回合仍在跑、这段没收尾、且它仍是最后一条：模型还在想
        // 正文或工具条目一到就先按落定渲染，收尾帧随后按 segment 回填耗时
        let live =
            ctx.last && matches!(ctx.turn.status, TurnStatus::Running) && elapsed_ms.is_none();
        // 标题不带任何前置符号：耗时没回来时后缀是省略号，回来就是 “ 2s”
        let header = TextNode::styled(
            format!("{}{}", t("chat.thinking"), duration_suffix(elapsed_ms)),
            self.theme.dim().italic(),
        );
        // 与工具卡同一套底色规则：折叠态只在悬停时浮起来，展开态常驻
        let highlight = Style::new().bg(self.theme.tool_background);
        let mut card = if open {
            Card::new(Some(highlight))
        } else {
            Card::new(None).hover(highlight)
        };
        // 标题与正文贴在一起；卡后留一行，把思考与助手正文分开
        card.push(header, WrapMode::Truncate, NOTE_INDENT);
        if !text.is_empty() {
            if open {
                card.push(
                    TextNode::styled(text, self.theme.dim()),
                    WrapMode::Wrap,
                    NOTE_BODY_INDENT,
                );
            } else if live {
                for line in thinking_preview(text, self.content_columns) {
                    card.push(
                        TextNode::from_spans(vec![
                            TextSpan::new("│ ", self.theme.dim().italic()),
                            TextSpan::new(line, self.theme.dim().italic()),
                        ]),
                        WrapMode::Truncate,
                        NOTE_BODY_INDENT,
                    );
                }
            }
        }
        self.push_card(card, Some(hit), expandable);
    }
}

/// 折叠态流式预览：固定 3 行，跟着最新到达的文本走
///
/// 行高恒定，流式追加不会让块身忽高忽矮；第一行补 `…` 表示前面还有内容，
/// 最后一行留给尾部——最新 token 长在行尾，从头部截会把它裁掉
fn thinking_preview(text: &str, columns: u16) -> Vec<String> {
    let budget = columns.saturating_sub(NOTE_BODY_INDENT + THINKING_BAR_WIDTH);
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(THINKING_PREVIEW_ROWS);
    (0..THINKING_PREVIEW_ROWS)
        .map(|index| {
            let line = lines.get(start + index).copied().unwrap_or("");
            let clipped = index == 0 && start > 0;
            let budget = if clipped {
                budget.saturating_sub(width(ELLIPSIS))
            } else {
                budget
            };
            let body = if index + 1 == THINKING_PREVIEW_ROWS {
                tail_ellipsis(line, budget)
            } else {
                truncate(line, budget)
            };
            if clipped {
                format!("{ELLIPSIS}{body}")
            } else {
                body
            }
        })
        .collect()
}

fn tail_ellipsis(text: &str, budget: u16) -> String {
    if budget == 0 {
        return String::new();
    }
    if width(text) <= budget {
        return text.to_owned();
    }
    let keep = budget.saturating_sub(width(ELLIPSIS));
    format!("{ELLIPSIS}{}", tail(text, keep))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_shows_the_last_three_lines_and_marks_the_head() {
        assert_eq!(thinking_preview("a\nb\nc", 40), ["a", "b", "c"]);
        assert_eq!(thinking_preview("a\nb\nc\nd\ne", 40), ["…c", "d", "e"]);
        assert_eq!(thinking_preview("only", 40), ["only", "", ""]);
    }

    #[test]
    fn preview_clips_the_newest_line_from_the_head() {
        // 列宽 12 → 缩进 4、竖线 2，正文预算 6 列
        let rows = thinking_preview(
            "a
b
abcdefghij",
            12,
        );
        assert_eq!(rows[2], "…fghij");
        assert_eq!(width(&rows[2]), 6);
    }
}
