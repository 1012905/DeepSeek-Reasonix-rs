//! 条目分发：按 `TranscriptItem` 变体摆行
//!
//! 文本、思考、图片的行数多，版式分别在 `blocks` 与 `thinking`；工具与宿主的
//! 卡片在 `tool` 与 `host`；一行提示走 `note`；这里只留短条目与分派本身

use tui_model::{CompactionReason, CompactionStatus, caps};
use tui_render::{TextNode, TextSpan, WrapMode, sanitize};
use tui_shell::{
    RequestResolution, SOURCE_GOAL, SOURCE_ORCH_EVENT, SOURCE_RCIP_BRIEF, SOURCE_TIME_CONTEXT,
    TranscriptItem, request_surfaces_available, skill_mark,
};

use crate::i18n::t;
use crate::screens::chat::transcript::row::MessageBar;

use super::tool::ToolPayload;
use super::{ItemCtx, RowBuilder};
use crate::format::{notice_detail, notice_text};

const COMPACTION_GLYPH: &str = "⚙";
/// 通知行的前缀：符号宽度参与排版，不进译文
const NOTICE_GLYPH: &str = "·";
/// 上下文注入的入口行：说明被替换成这一行，不再铺开信封原文
const CONTEXT_GLYPH: &str = "↳";
/// 消息正文的缩进：与竖条同宽，第一条消息与模型正文对齐
const MESSAGE_INDENT: u16 = 2;

impl RowBuilder<'_> {
    /// 用户消息的行内容：技能触发的 `@skill:<name>` 用强调色排成整枚，
    /// 后面跟一个空格和任务正文；任务为空时只有这枚 chip
    fn user_message_node(&self, text: &str, skills: &[String]) -> TextNode {
        let content = self.theme.user();
        if skills.is_empty() {
            return TextNode::styled(text, content);
        }
        let chip = self.theme.accent();
        let mut spans = Vec::new();
        let mut atoms = Vec::new();
        let mut offset = 0usize;
        for (index, skill) in skills.iter().enumerate() {
            if index > 0 {
                spans.push(TextSpan::new(" ", content));
                offset += 1;
            }
            let label = sanitize(&skill_mark(skill));
            atoms.push(offset..offset + label.len());
            offset += label.len();
            spans.push(TextSpan::new(label, chip));
        }
        if !text.is_empty() {
            spans.push(TextSpan::new(" ", content));
            spans.push(TextSpan::new(text, content));
        }
        TextNode::from_spans(spans).keep_together(atoms)
    }

    /// 用户消息的竖条：常驻，不随焦点变化；模型侧那根按请求分段，不走这里
    fn user_bar(&self, ctx: &ItemCtx<'_>) -> MessageBar {
        MessageBar {
            key: format!("{}:{}", ctx.turn.turn.as_str(), ctx.item),
            persistent: true,
            tail: false,
            style: self.theme.user(),
        }
    }

    pub(super) fn item(&mut self, ctx: &ItemCtx<'_>, item: &TranscriptItem) {
        match item {
            TranscriptItem::User {
                text,
                attachments,
                skills,
                ..
            } => {
                self.message_bar = Some(self.user_bar(ctx));
                self.push(
                    self.user_message_node(text, skills),
                    WrapMode::Wrap,
                    MESSAGE_INDENT,
                    None,
                    1,
                );
                // 附件缩略图跟在用户正文之后；字节走媒体的本地缓存，重放才回源
                for blob in attachments {
                    self.image(blob);
                }
                self.end_message();
            }
            TranscriptItem::Text { text } => {
                self.text(text);
            }
            TranscriptItem::Thinking {
                text,
                segment,
                elapsed_ms,
            } if self.capabilities.has(caps::CHAT_REASONING) => {
                self.thinking(ctx, text, segment, *elapsed_ms);
            }
            TranscriptItem::ToolCall {
                call_id,
                name,
                arguments,
                key_field,
                result,
                progress,
                diffs,
                file_contents,
                images,
                children,
                children_truncated,
            } if self.capabilities.has(caps::CHAT_TOOLS) => {
                self.tool_call(
                    ctx,
                    call_id,
                    name,
                    arguments,
                    key_field.as_deref(),
                    ToolPayload {
                        result: result.as_ref(),
                        progress: progress.as_deref(),
                        diffs,
                        file_contents,
                        images,
                        children,
                        children_truncated: *children_truncated,
                    },
                );
            }
            TranscriptItem::ToolResult {
                output, is_error, ..
            } if self.capabilities.has(caps::CHAT_TOOLS) => {
                self.tool_result(output, *is_error);
            }
            TranscriptItem::Diff { file } if self.capabilities.has(caps::CHAT_DIFF) => {
                self.diff_card(file);
            }
            TranscriptItem::Image { blob } if self.capabilities.has(caps::CHAT_IMAGES) => {
                self.image(blob);
            }
            TranscriptItem::FileRef { path } => {
                let text = format!("{}{path}", t("chat.file"));
                self.note(
                    TextNode::styled(text, self.theme.dim()),
                    WrapMode::Wrap,
                    1,
                    None,
                );
            }
            TranscriptItem::FileContent { file } => {
                self.file_content_card(file);
            }
            TranscriptItem::Notice { code, params } => {
                let text = format!("{NOTICE_GLYPH} {}", notice_text(code, params));
                let header = TextNode::styled(text, self.theme.dim());
                // 上游原文（错误原因之类）不占折叠行，点开才铺
                match notice_detail(code, params) {
                    Some(detail) => self.fold_note(ctx, header, WrapMode::Wrap, &detail),
                    None => self.note(header, WrapMode::Wrap, 1, None),
                }
            }
            TranscriptItem::Compaction { compaction }
                if self.capabilities.has(caps::SESSIONS_COMPACT) =>
            {
                let (state, style) = match compaction.status {
                    CompactionStatus::Running => (t("compaction.running"), self.theme.accent()),
                    CompactionStatus::Completed => (t("compaction.completed"), self.theme.dim()),
                    CompactionStatus::Failed => (t("compaction.failed"), self.theme.error()),
                };
                let reason = match compaction.reason {
                    CompactionReason::Manual => t("compaction.manual"),
                    CompactionReason::Auto => t("compaction.auto"),
                };
                let tokens = match (compaction.tokens_before, compaction.tokens_after) {
                    (Some(before), Some(after)) => {
                        format!(" · {before} → {after} {}", t("chat.usage"))
                    }
                    (Some(before), None) => format!(" · {before} {}", t("chat.usage")),
                    _ => String::new(),
                };
                let header = TextNode::styled(
                    format!(
                        "{COMPACTION_GLYPH} {} · {reason} · {state}{tokens}",
                        t("chat.compaction")
                    ),
                    style,
                );
                // 没有摘要就没有第二态，`fold_note` 会退化成不可展开的一行
                self.fold_note(
                    ctx,
                    header,
                    WrapMode::Truncate,
                    compaction.summary.as_deref().unwrap_or(""),
                );
                if let Some(error) = &compaction.error {
                    self.push(
                        TextNode::styled(format!("  {}", error.message), self.theme.error()),
                        WrapMode::Wrap,
                        4,
                        None,
                        1,
                    );
                }
            }
            TranscriptItem::Request {
                request,
                resolution,
            } if request_surfaces_available(self.capabilities, request.kind) => {
                let label = match resolution {
                    None => t("chat.request_pending"),
                    Some(RequestResolution::Answered(_)) => t("chat.request_answered"),
                    Some(RequestResolution::Cancelled(_)) => t("chat.request_cancelled"),
                };
                let node = TextNode::styled(
                    format!("{}{} · {}", t("chat.request"), request.title, label),
                    self.theme.accent(),
                );
                let hit = resolution
                    .is_none()
                    .then(|| format!("request:{}", request.id));
                self.note(node, WrapMode::Wrap, 1, hit);
            }
            // 上下文注入只进轨迹屏；协议说明与目标续跑在正文里留一行入口
            TranscriptItem::Context { source, text } => self.context(ctx, source, text),
            TranscriptItem::HostCall {
                id,
                tool,
                body,
                outcome,
            } => self.host_call(ctx, id, tool, body, outcome.as_ref()),
            _ => {}
        }
    }

    /// 上下文注入的入口行：折叠时一行，点开铺注入原文；其余来源不进正文
    ///
    /// 说明与随行要求各自成段，中间空一行
    fn context(&mut self, ctx: &ItemCtx<'_>, source: &str, text: &str) {
        let label = match source {
            SOURCE_RCIP_BRIEF => t("chat.rcip_brief"),
            SOURCE_TIME_CONTEXT => t("chat.time_context"),
            SOURCE_GOAL => t("chat.goal_context"),
            SOURCE_ORCH_EVENT => t("chat.orch_event"),
            _ => return,
        };
        let header = TextNode::styled(format!("{CONTEXT_GLYPH} {label}"), self.theme.dim());
        self.fold_note(ctx, header, WrapMode::Truncate, text);
    }
}
