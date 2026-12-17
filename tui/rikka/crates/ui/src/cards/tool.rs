//! 工具卡：标题是一个状态点加工具名与参数摘要，正文是结果；展开后补文件正文与 diff
//!
//! 折叠态最多两行：标题 `● name(args)` 与结果首行 `└ …`；参数摘要压成一行按列宽截断，
//! 放不下时展开后再补完整内容。适配器声明了关键字段时，摘要取该字段的值（字符串按
//! JSON 转义后加双引号），原始 JSON 不再上卡；未声明、解析失败或字段缺失时按参数
//! 原文展示。点的颜色就是状态：黄执行中、绿完成、红失败；工具名固定取亮橙，不随状态变。
//! 结果首行过长或后面还有内容时以省略号收尾。展开后参数按列宽换行，文件正文按行号铺开，
//! diff 画统一 patch 视图，结果整体合成一个文本节点，按
//! `TOOL_EXPANDED_MAX_BYTES` / `TOOL_EXPANDED_MAX_LINES` 截断，截断处尾部补省略号；
//! 整卡任意一行都响应同一个折叠键
//!
//! 结果区可以被过程帧改写：终态之前适配器发 `tool_progress`，折叠行显示它，点色仍黄；
//! 终态到达就由结果取代。标题始终是调用事实，不随进度变化
//!
//! 这次调用产出的图片排在结果下面，只在展开时出现——折叠态用标题里的张数提示
//!
//! 子代理的内部活动以树的形式挂在发起它的那张卡下：子条目各占一行，引导线由
//! `rikka_tui::tree` 给，最多铺两级；子条目自己也能展开看结果，折叠键带父前缀，
//! 两个子代理用同一个 `call_id` 也不会串
//!
//! 底色按态给：折叠态不铺，指针悬停才亮；展开态常驻，读长结果时不会忽隐忽现。
//! 展开后和折叠一模一样时这张卡没有第二态，只按卡身份亮悬停，不登记点击：
//! 点它不展开也不收起，焦点落到所属请求

use tui_model::{BlobRef, caps};
use tui_render::{Style, TextNode, TextSpan, WrapMode, floor_boundary};
use tui_shell::{DiffFile, FileContent, ToolOutcome, TranscriptItem};

use crate::i18n::tf;
use rikka_tui::highlight;
use rikka_tui::text::{ELLIPSIS, truncate, width};
use rikka_tui::tree;

use super::call::{
    CALL_BODY_INDENT, CALL_DOT, CALL_HEADER_INDENT, CALL_RESULT_GLYPH, CALL_RESULT_PREFIX_COLUMNS,
    header_arguments,
};
use super::card::{Card, RowHit};
use super::clip::expanded_block;
use super::{ItemCtx, RowBuilder};
use crate::format::{key_field_value, preview, tool_status};

/// 折叠态只看首行，先剪到这么多字节，免得超长单行每次全量量宽
const TOOL_PREVIEW_BYTES: usize = 4 * 1024;
/// 展开态的结果字节上限；结果合成一个文本节点，太大会拖慢换行与绘制
const TOOL_EXPANDED_MAX_BYTES: usize = 1024 * 1024;
/// 展开态的结果行数上限；大量空行也会把换行后的行高撑爆
const TOOL_EXPANDED_MAX_LINES: usize = 8_000;
/// 无主的工具结果只留几行预览
const ORPHAN_RESULT_LINES: usize = 4;
const ORPHAN_RESULT_CHARS: usize = 300;
/// 树最多铺几级：子代理再套一层就到顶，更深的子树不画
const TREE_MAX_DEPTH: usize = 2;

/// 一次调用挂上的产出：结果、过程帧、文件变更、文件正文、图片与子条目，都按 `call_id` 归属
pub(super) struct ToolPayload<'a> {
    pub result: Option<&'a ToolOutcome>,
    pub progress: Option<&'a str>,
    pub diffs: &'a [DiffFile],
    pub file_contents: &'a [FileContent],
    pub images: &'a [BlobRef],
    pub children: &'a [TranscriptItem],
    pub children_truncated: usize,
}

impl RowBuilder<'_> {
    /// 参数与结果都跟着 `call_id` 折叠，整卡共用一个命中 id
    pub(super) fn tool_call(
        &mut self,
        ctx: &ItemCtx<'_>,
        call_id: &str,
        name: &str,
        arguments: &str,
        key_field: Option<&str>,
        payload: ToolPayload<'_>,
    ) {
        let ToolPayload {
            result,
            progress,
            diffs,
            file_contents,
            images,
            children,
            children_truncated,
        } = payload;
        let key = format!("call:{call_id}");
        let (_, tone) = tool_status(result, &self.theme);
        let budget = self.content_columns.saturating_sub(CALL_BODY_INDENT);
        // 关键字段命中时用字段值替换整段参数，原始 JSON 不再上卡；展示值已转义加引号
        let value = key_field_value(arguments, key_field);
        let shown = value
            .as_ref()
            .map_or(arguments, |value| value.shown.as_str());
        // 关键字段常是路径：`read`/`edit` 一类工具的结果就是那个文件的源码，语言按原值认
        let language = self.language(
            value
                .as_ref()
                .and_then(|value| highlight::from_path(&value.text)),
        );
        let (args, clipped) = header_arguments(
            name,
            shown,
            self.content_columns.saturating_sub(CALL_HEADER_INDENT),
        );
        // 结果区取值：终态优先，没有终态时用过程帧。空文本一律当作没有
        let body = output_of(result, progress);
        // 展开和折叠长得一样时这张卡没有第二态：不登记卡级点击，悬停仍逐卡点亮
        let expandable = has_second_state(
            clipped,
            self.capabilities.has(caps::CHAT_DIFF) && !diffs.is_empty(),
            !file_contents.is_empty(),
            !images.is_empty(),
            !children.is_empty(),
            body.map(|(text, _)| text),
            budget,
        );
        let open = expandable && ctx.expanded.contains(&key);
        // 折叠态融进正文，指针落上去才浮起来
        let highlight = Style::new().bg(self.theme.tool_background);
        let mut card = if open {
            Card::new(Some(highlight))
        } else {
            Card::new(None).hover(highlight)
        };
        #[cfg(feature = "media")]
        let mut media_keys = Vec::new();
        let mut header = vec![
            TextSpan::new(CALL_DOT, tone.bold()),
            TextSpan::new(format!(" {name}"), self.theme.tool().bold()),
        ];
        if let Some(args) = args {
            header.push(TextSpan::new(args, self.theme.dim()));
        }
        if !images.is_empty() {
            header.push(TextSpan::new(image_note(images.len()), self.theme.dim()));
        }
        card.push(
            TextNode::from_spans(header),
            WrapMode::Truncate,
            CALL_HEADER_INDENT,
        );
        // 标题放不下的参数，展开后补完整内容；放得下就不重复
        if open && clipped {
            card.push(
                TextNode::styled(shown.trim(), self.theme.dim()),
                WrapMode::Wrap,
                CALL_BODY_INDENT,
            );
        }
        if open && !file_contents.is_empty() {
            self.push_file_contents(&mut card, file_contents, CALL_BODY_INDENT, budget);
        }
        if open && self.capabilities.has(caps::CHAT_DIFF) && !diffs.is_empty() {
            let renders = super::diff::diff_renders(diffs);
            self.push_diff_body(&mut card, &renders, CALL_BODY_INDENT, budget);
        }
        // 子活动排在结果之前：树里的每一步都发生在这次调用收尾以前
        if open && !children.is_empty() {
            self.push_children(
                &mut card,
                ctx,
                children,
                children_truncated,
                &format!("{call_id}/"),
                &mut Vec::new(),
            );
        }
        if let Some((text, is_error)) = body {
            let style = if is_error {
                self.theme.error()
            } else {
                self.theme.dim()
            };
            if open {
                let text = expanded_text(text, TOOL_EXPANDED_MAX_LINES, TOOL_EXPANDED_MAX_BYTES);
                let spans = highlight::spans_or(&text, language, &self.theme, style);
                card.push(
                    TextNode::from_spans(spans),
                    WrapMode::Wrap,
                    CALL_BODY_INDENT,
                );
            } else {
                collapsed_result(&mut card, text, style, budget);
            }
        }
        if open {
            // 图片排在结果之后：产出顺序是「文本 + 图」，卡内也照这个次序摆
            #[cfg(feature = "media")]
            for blob in images {
                let row = self.image_row(blob);
                media_keys.push(row.key);
                card.push_media(row, CALL_BODY_INDENT);
            }
            #[cfg(not(feature = "media"))]
            for blob in images {
                card.push_placeholder(self.image_placeholder(blob), CALL_BODY_INDENT);
            }
        }
        self.push_card(card, Some(format!("tool:{key}")), expandable);
        #[cfg(feature = "media")]
        for key in media_keys {
            self.register_media(key);
        }
    }

    /// 子代理的树：一行一条，末项用 `└` 收尾，展开体按引导线对齐
    ///
    /// `path` 是父链条前缀（以 `/` 收尾），子条目的折叠键是 `call:{path}{call_id}`，
    /// 两个子代理用了同一个 `call_id` 也不会串。最多铺 `TREE_MAX_DEPTH` 级
    fn push_children(
        &mut self,
        card: &mut Card,
        ctx: &ItemCtx<'_>,
        children: &[TranscriptItem],
        truncated: usize,
        path: &str,
        follows: &mut Vec<bool>,
    ) {
        let depth = follows.len() + 1;
        let guide_width = tree::width(depth);
        let child_budget = self
            .content_columns
            .saturating_sub(CALL_HEADER_INDENT)
            .saturating_sub(guide_width);
        // 展开体与参数续行都从引导线后面起，换行时悬挂对齐到结果正文
        let hang = guide_width + CALL_RESULT_PREFIX_COLUMNS;
        for (index, child) in children.iter().enumerate() {
            let last = index + 1 == children.len();
            let TranscriptItem::ToolCall {
                call_id,
                name,
                arguments,
                key_field,
                result,
                progress,
                children: grandchildren,
                children_truncated,
                ..
            } = child
            else {
                continue;
            };
            let path = format!("{path}{call_id}");
            let key = format!("call:{path}");
            let (_, tone) = tool_status(result.as_ref(), &self.theme);
            let value = key_field_value(arguments, key_field.as_deref());
            let shown = value
                .as_ref()
                .map_or(arguments.as_str(), |value| value.shown.as_str());
            let (args, clipped) = header_arguments(name, shown, child_budget);
            let body = output_of(result.as_ref(), progress.as_deref());
            let nested = depth < TREE_MAX_DEPTH && !grandchildren.is_empty();
            // 子条目折叠时只有标题，结果再短也要能展开
            let expandable = clipped || nested || body.is_some();
            let trunk = tree::trunk(follows, last);
            let mut spans = vec![
                TextSpan::new(tree::guide(follows, last), self.theme.dim()),
                TextSpan::new(CALL_DOT, tone.bold()),
                TextSpan::new(format!(" {name}"), self.theme.tool().bold()),
            ];
            if let Some(args) = args {
                spans.push(TextSpan::new(args, self.theme.dim()));
            }
            card.push_hit(
                TextNode::from_spans(spans),
                WrapMode::Truncate,
                CALL_HEADER_INDENT,
                Some(RowHit {
                    key: format!("tool:{key}"),
                    clickable: expandable,
                }),
            );
            if !expandable || !ctx.expanded.contains(&key) {
                continue;
            }
            if clipped {
                card.push(
                    TextNode::styled(format!("{trunk}  {}", shown.trim()), self.theme.dim())
                        .hang(hang),
                    WrapMode::Wrap,
                    CALL_HEADER_INDENT,
                );
            }
            if let Some((text, is_error)) = body {
                let style = if is_error {
                    self.theme.error()
                } else {
                    self.theme.dim()
                };
                let text = expanded_text(text, TOOL_EXPANDED_MAX_LINES, TOOL_EXPANDED_MAX_BYTES);
                let text = text
                    .split('\n')
                    .map(|line| format!("{trunk}{line}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let spans = highlight::spans_or(&text, None, &self.theme, style);
                card.push(
                    TextNode::from_spans(spans).hang(hang),
                    WrapMode::Wrap,
                    CALL_HEADER_INDENT,
                );
            }
            if nested {
                follows.push(!last);
                self.push_children(
                    card,
                    ctx,
                    grandchildren,
                    *children_truncated,
                    &format!("{path}/"),
                    follows,
                );
                follows.pop();
            }
        }
        if truncated > 0 {
            let count = truncated.to_string();
            let text = tf("chat.subagent_more", &[("count", &count)]);
            card.push(
                TextNode::styled(
                    format!("{}… {text}", tree::trunk(follows, true)),
                    self.theme.dim(),
                ),
                WrapMode::Truncate,
                CALL_HEADER_INDENT,
            );
        }
    }

    /// 收不到调用的结果（回放截断或别的客户端发起）没有卡可挂，按正文补一行
    pub(super) fn tool_result(&mut self, output: &str, is_error: bool) {
        let text = preview(output, ORPHAN_RESULT_LINES, ORPHAN_RESULT_CHARS);
        if text.trim().is_empty() {
            return;
        }
        let style = if is_error {
            self.theme.error()
        } else {
            self.theme.dim()
        };
        self.push(
            TextNode::styled(format!("{CALL_RESULT_GLYPH} {text}"), style),
            WrapMode::Wrap,
            2,
            None,
            1,
        );
    }
}

/// 结果区该显示哪一段：终态优先，没有终态时用过程帧；空文本一律当作没有
fn output_of<'a>(
    result: Option<&'a ToolOutcome>,
    progress: Option<&'a str>,
) -> Option<(&'a str, bool)> {
    result
        .filter(|result| !result.output.trim().is_empty())
        .map(|result| (result.output.as_str(), result.is_error))
        .or_else(|| {
            progress
                .filter(|text| !text.trim().is_empty())
                .map(|text| (text, false))
        })
}

/// 标题尾部的图片张数提示
fn image_note(count: usize) -> String {
    let count = count.to_string();
    format!(" · {}", tf("chat.image_count", &[("count", &count)]))
}

/// 展开是否比折叠多出东西：藏在列宽外的参数、文件正文、diff、图片、子条目，以及折叠
/// 预览放不下的结果或过程帧。一样都没有时这张卡只有一态，点击与悬停都不该有反应
fn has_second_state(
    args_clipped: bool,
    diffs: bool,
    file_contents: bool,
    images: bool,
    children: bool,
    output: Option<&str>,
    budget: u16,
) -> bool {
    if args_clipped || diffs || file_contents || images || children {
        return true;
    }
    let Some(output) = output else {
        return false;
    };
    let mut lines = output.lines();
    let Some(first) = lines.next() else {
        return false;
    };
    // 折叠态只画首行并按列宽截断；放得下的单行展开后一字不差，两态看起来一样
    lines.next().is_some() || width(first) > budget.saturating_sub(CALL_RESULT_PREFIX_COLUMNS)
}

/// 折叠态：只留结果首行，后面还有内容时补省略号
fn collapsed_result(card: &mut Card, output: &str, style: Style, budget: u16) {
    let first = output.lines().next().unwrap_or("");
    let capped = if first.len() > TOOL_PREVIEW_BYTES {
        &first[..floor_boundary(first, TOOL_PREVIEW_BYTES)]
    } else {
        first
    };
    let more = capped.len() < first.len() || output.lines().nth(1).is_some();
    // 前缀也占列，预算先扣掉，免得省略号被行尾截断吃掉
    let budget = budget.saturating_sub(CALL_RESULT_PREFIX_COLUMNS);
    let text = truncate(capped, budget);
    let text = if more && !text.ends_with(ELLIPSIS) {
        format!("{text}{ELLIPSIS}")
    } else {
        text
    };
    card.push(
        TextNode::styled(format!("{CALL_RESULT_GLYPH} {text}"), style),
        WrapMode::Truncate,
        CALL_BODY_INDENT,
    );
}

/// 展开态正文：首行带结果前缀，续行缩进对齐；截断时末尾补省略号
fn expanded_text(output: &str, max_lines: usize, max_bytes: usize) -> String {
    expanded_block(output, CALL_RESULT_GLYPH, max_lines, max_bytes)
}

#[cfg(test)]
mod tests {
    use super::super::clip::clip;
    use super::*;

    #[test]
    fn clip_caps_the_expanded_view_at_eight_thousand_lines() {
        let output = "x\n".repeat(TOOL_EXPANDED_MAX_LINES + 1);
        let clipped = clip(&output, TOOL_EXPANDED_MAX_LINES, TOOL_EXPANDED_MAX_BYTES);
        assert_eq!(clipped.lines.len(), TOOL_EXPANDED_MAX_LINES);
        assert!(clipped.truncated);
    }

    #[test]
    fn clip_reserves_room_for_the_tail_marker() {
        let output = "x".repeat(TOOL_EXPANDED_MAX_BYTES + 1);
        let clipped = clip(&output, TOOL_EXPANDED_MAX_LINES, TOOL_EXPANDED_MAX_BYTES);
        assert_eq!(clipped.lines.len(), 1);
        assert_eq!(
            clipped.lines[0].len(),
            TOOL_EXPANDED_MAX_BYTES - ELLIPSIS.len()
        );
        assert!(clipped.truncated);
    }

    #[test]
    fn expanded_text_joins_the_lines_under_one_glyph() {
        assert_eq!(expanded_text("a\nb", 8, 1024), "└ a\n  b");
    }

    #[test]
    fn expanded_text_marks_a_truncated_tail() {
        assert_eq!(
            expanded_text("aaaa\nbbbb\ncccc", 2, 1024),
            "└ aaaa\n  bbbb…"
        );
    }
}
