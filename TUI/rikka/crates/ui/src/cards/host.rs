//! 宿主调用卡：与工具卡同一条标题 `● name(摘要)`，结果首行跟在下面
//!
//! 与工具卡共用卡片底色规则、标题语法与缩进；同样地，展开与折叠长得一样时不登记卡级点击，悬停仍逐卡点亮。正文是模型写的原始载荷（JSON、SVG 源码……），
//! 工具声明了关键字段且载荷是 JSON 对象时，取该字段的值当摘要（字符串转义后加双引号），解析失败再回退原文；
//! 前端不做其余解释。摘要只取首行，压平并按列宽截断；载荷还有后续行或摘要被切掉时，
//! 展开按文本换行并封顶，整卡响应同一个折叠键。点的颜色就是状态，工具名与工具卡同取
//! 亮橙；未送达没法只用颜色表达，保留文字。工具声明了媒体类型（`kind`）时正文改交给
//! 媒体层，摘要不进标题，展开才铺源码。回灌信封带回结果全文时，展开态在结果行下面
//! 把它铺开，折叠态仍只留首行或失败码

#[cfg(feature = "media")]
use std::sync::Arc;

#[cfg(feature = "media")]
use tui_media::SVG_MAX_ROWS;
use tui_render::{Style, TextNode, TextSpan, WrapMode};
use tui_shell::HostOutcome;

#[cfg(feature = "media")]
use crate::i18n::t;
#[cfg(feature = "media")]
use crate::media;
use rikka_tui::highlight;
use rikka_tui::text::{ELLIPSIS, truncate, width};
use rikka_tui::theme::Theme;

use super::call::{
    CALL_BODY_INDENT, CALL_DOT, CALL_HEADER_INDENT, CALL_RESULT_GLYPH, CALL_RESULT_PREFIX_COLUMNS,
    header_arguments,
};
use super::card::Card;
use super::clip::{clip, expanded_block};
use super::{ItemCtx, RowBuilder};
use crate::format::{host_status, key_field_value, preview};
#[cfg(feature = "media")]
use crate::screens::chat::transcript::row::{MediaRow, MediaRowKind};

/// 摘要只看首行，先按字符数剪一刀；列宽截断负责对齐
const HOST_PREVIEW_CHARS: usize = 180;
/// 展开态的字节与行数上限；body 本身不设协议上限，这里只封渲染量
const HOST_EXPANDED_MAX_BYTES: usize = 64 * 1024;
const HOST_EXPANDED_MAX_LINES: usize = 2_000;
/// 媒体还没渲染出来时占的高度；和 Mermaid 块的初值一致
#[cfg(feature = "media")]
const HOST_MEDIA_PREVIEW_ROWS: u16 = 12;

impl RowBuilder<'_> {
    pub(super) fn host_call(
        &mut self,
        ctx: &ItemCtx<'_>,
        id: &str,
        tool: &str,
        body: &str,
        outcome: Option<&HostOutcome>,
    ) {
        let key = format!("host:{id}");
        let status = host_status(outcome, &self.theme);
        let tone = status.map_or_else(|| self.theme.dim(), |(_, tone)| tone);
        let budget = self.content_columns.saturating_sub(CALL_BODY_INDENT);
        // `kind` 是工具声明的展示类型：认识的交给媒体层，其余按文本
        let host = self.host_tools.get(tool).copied();
        #[cfg(feature = "media")]
        let svg = host.is_some_and(|host| host.kind == "svg");
        #[cfg(not(feature = "media"))]
        let svg = false;
        // 关键字段命中时用字段值当摘要，避免整段 JSON 上卡；展示值已转义加引号
        let value = if svg {
            None
        } else {
            key_field_value(body, host.and_then(|host| host.key_field)).map(|value| value.shown)
        };
        let shown = value.as_deref().unwrap_or(body);
        // 标题里的摘要与工具卡同一条：只取首行、压平后按列宽截断；媒体载荷不把源码塞进来
        let (args, clipped) = if svg {
            (None, false)
        } else {
            let summary = preview(shown.trim_start(), 1, HOST_PREVIEW_CHARS);
            header_arguments(
                tool,
                &summary,
                self.content_columns.saturating_sub(CALL_HEADER_INDENT),
            )
        };
        // 展开和折叠长得一样时这张卡没有第二态：不登记卡级点击，悬停仍逐卡点亮
        let text_more = !svg && (clipped || has_second_state(false, shown, budget));
        let expandable =
            has_second_state(svg, shown, budget) || text_more || result_has_more(outcome, budget);
        let open = expandable && ctx.expanded.contains(&key);
        // 与工具卡同一套底色规则：折叠态只在悬停时浮起来，展开态常驻
        let highlight = Style::new().bg(self.theme.tool_background);
        let mut card = if open {
            Card::new(Some(highlight))
        } else {
            Card::new(None).hover(highlight)
        };
        let mut header = vec![
            TextSpan::new(CALL_DOT, tone.bold()),
            TextSpan::new(format!(" {tool}"), self.theme.tool().bold()),
        ];
        if let Some(args) = args {
            header.push(TextSpan::new(args, self.theme.dim()));
        }
        // 未送达没有颜色可表达，保留文字；其余状态只看点色
        if let Some((state, tone)) = status
            && matches!(outcome, Some(HostOutcome::Undelivered))
        {
            header.push(TextSpan::new(format!(" · {state}"), tone));
        }
        card.push(
            TextNode::from_spans(header),
            WrapMode::Truncate,
            CALL_HEADER_INDENT,
        );
        // `kind` 是工具声明的展示类型：认识的交给媒体层，其余按文本
        #[cfg(feature = "media")]
        if svg && !body.trim().is_empty() {
            self.push_host_media(&mut card, id, body);
            if open {
                card.push(
                    TextNode::styled(expanded_body(body), self.theme.dim()),
                    WrapMode::Wrap,
                    CALL_BODY_INDENT,
                );
            }
        } else if open && text_more && !shown.trim().is_empty() {
            self.push_host_text(&mut card, shown);
        }
        #[cfg(not(feature = "media"))]
        if open && text_more && !shown.trim().is_empty() {
            self.push_host_text(&mut card, shown);
        }
        if let Some((text, style)) = host_result_block(outcome, &self.theme, open, budget) {
            card.push(
                TextNode::styled(text, style),
                if open {
                    WrapMode::Wrap
                } else {
                    WrapMode::Truncate
                },
                CALL_BODY_INDENT,
            );
        }
        self.push_card(card, Some(key), expandable);
    }

    /// 非媒体载荷的展开正文：按文本换行并封顶
    fn push_host_text(&mut self, card: &mut Card, body: &str) {
        let text = expanded_body(body);
        let spans = highlight::spans_or(
            &text,
            self.language(json_language(&text)),
            &self.theme,
            self.theme.dim(),
        );
        card.push(
            TextNode::from_spans(spans),
            WrapMode::Wrap,
            CALL_BODY_INDENT,
        );
    }

    /// 载荷进卡：宽度按正文列数去掉缩进，高度封在 24 行；渲染完按实际行数重排
    #[cfg(feature = "media")]
    fn push_host_media(&mut self, card: &mut Card, id: &str, body: &str) {
        let source: Arc<str> = Arc::from(body);
        let width = self.content_columns.saturating_sub(CALL_BODY_INDENT).max(1);
        let key = media::host_key(
            &self.session,
            id,
            "svg",
            &source,
            width,
            SVG_MAX_ROWS,
            self.cell_px,
            &self.theme,
        );
        let request = media::host_request(
            key,
            &self.session,
            source,
            width,
            SVG_MAX_ROWS,
            self.cell_px,
            &self.theme,
        );
        let height = self
            .media
            .cells(key)
            .map_or(HOST_MEDIA_PREVIEW_ROWS, |(_, height)| height.max(1));
        card.push_media(
            MediaRow {
                key,
                request,
                alt_key: None,
                kind: MediaRowKind::Host,
                height,
                alt: t("chat.svg").to_owned(),
                theme: self.theme,
                protocol: self.protocol,
                // 点图折卡：宿主图没有大图预览，命中键与整卡一致
                hit: Some(format!("host:{id}")),
                side: None,
                portrait: None,
            },
            CALL_BODY_INDENT,
        );
        self.register_media(key);
    }
}

/// 载荷首字符是 `{`/`[` 时按 JSON 分词；命令输出一类的纯文本保持素色
fn json_language(body: &str) -> Option<rikka_tui::highlight::Language> {
    let body = body.trim_start();
    (body.starts_with('{') || body.starts_with('[')).then_some(rikka_tui::highlight::Language::Json)
}

/// 展开是否比折叠多出东西：SVG 的源码只在展开时铺；纯文本载荷看首行之后还有没有内容、
/// 首行会不会被列宽或字符上限切掉。都没有时这张卡只有一态
fn has_second_state(svg: bool, body: &str, budget: u16) -> bool {
    if svg && !body.trim().is_empty() {
        return true;
    }
    let body = body.trim_start();
    let mut lines = body.lines();
    let Some(first) = lines.next() else {
        return false;
    };
    lines.next().is_some() || first.chars().count() > HOST_PREVIEW_CHARS || width(first) > budget
}

/// 结果区有没有展开态：成功看全文比首行多多少，失败的原因只在展开时铺
fn result_has_more(outcome: Option<&HostOutcome>, budget: u16) -> bool {
    let detail = match outcome {
        Some(HostOutcome::Ok { detail, .. } | HostOutcome::Error { detail, .. }) => {
            detail.as_deref().unwrap_or("")
        }
        _ => return false,
    };
    let detail = detail.trim();
    if detail.is_empty() {
        return false;
    }
    if matches!(outcome, Some(HostOutcome::Error { .. })) {
        return true;
    }
    let mut lines = detail.lines();
    let Some(first) = lines.next() else {
        return false;
    };
    lines.next().is_some() || first.chars().count() > HOST_PREVIEW_CHARS || width(first) > budget
}

/// 结果区：折叠放首行或失败码，展开放全文（首行带 `└`，续行对齐到正文）
fn host_result_block(
    outcome: Option<&HostOutcome>,
    theme: &Theme,
    open: bool,
    budget: u16,
) -> Option<(String, Style)> {
    match outcome {
        Some(HostOutcome::Ok { summary, detail }) => {
            if open && let Some(detail) = detail.as_deref().filter(|text| !text.trim().is_empty()) {
                return Some((
                    expanded_block(
                        detail.trim_start(),
                        CALL_RESULT_GLYPH,
                        HOST_EXPANDED_MAX_LINES,
                        HOST_EXPANDED_MAX_BYTES,
                    ),
                    theme.dim(),
                ));
            }
            if summary.trim().is_empty() {
                return None;
            }
            Some((collapsed_result(summary, budget), theme.dim()))
        }
        Some(HostOutcome::Error { summary, detail }) => {
            if summary.trim().is_empty() {
                return None;
            }
            let mut text = collapsed_result(summary, budget);
            if open && let Some(detail) = detail.as_deref().filter(|text| !text.trim().is_empty()) {
                let clipped = clip(detail, HOST_EXPANDED_MAX_LINES, HOST_EXPANDED_MAX_BYTES);
                for line in clipped.lines {
                    text.push('\n');
                    text.push_str("  ");
                    text.push_str(line);
                }
                if clipped.truncated {
                    text.push_str(ELLIPSIS);
                }
            }
            Some((text, theme.error()))
        }
        _ => None,
    }
}

fn collapsed_result(summary: &str, budget: u16) -> String {
    format!(
        "{CALL_RESULT_GLYPH} {}",
        truncate(summary, budget.saturating_sub(CALL_RESULT_PREFIX_COLUMNS))
    )
}

/// 展开态正文：保留原始换行，截断处补省略号
fn expanded_body(body: &str) -> String {
    let clipped = clip(body, HOST_EXPANDED_MAX_LINES, HOST_EXPANDED_MAX_BYTES);
    let mut text = clipped.lines.join("\n");
    if clipped.truncated {
        text.push_str(ELLIPSIS);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 只有花括号或方括号开头的载荷才按 JSON 分词；命令输出保持素色
    #[test]
    fn only_a_json_looking_payload_takes_the_json_scanner() {
        assert_eq!(
            json_language("  {\"a\": 1}"),
            Some(highlight::Language::Json)
        );
        assert_eq!(json_language("[1, 2]"), Some(highlight::Language::Json));
        assert_eq!(json_language("ls -la"), None);
        assert_eq!(json_language(""), None);
    }

    #[test]
    fn expanded_body_keeps_line_breaks_and_marks_a_truncated_tail() {
        assert_eq!(expanded_body("a\nb"), "a\nb");
        let body = "x\n".repeat(HOST_EXPANDED_MAX_LINES + 1);
        let text = expanded_body(&body);
        assert_eq!(text.lines().count(), HOST_EXPANDED_MAX_LINES);
        assert!(text.ends_with(ELLIPSIS));
    }
}
