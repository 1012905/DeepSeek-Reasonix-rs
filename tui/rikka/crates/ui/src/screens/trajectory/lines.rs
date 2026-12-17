//! 轨迹行的文本与颜色：折叠行、展开体、回合分隔
//!
//! 只产出「一段一段的文本」，宽度裁剪与换行都在这里做完；绘制端只管落笔。
//! 折叠行一律单行：换行符先换成空格，免得一条拆成多行。
//! 工具调用与宿主调用的状态只画行首标记：`✓` 完成、`✗` 失败、`●` 运行中、
//! `⊘` 未送达，颜色与工具卡的状态点同源

use tui_model::CompactionStatus;
use tui_render::{Color, Style, TextSpan, sanitize};
use tui_shell::{
    DiffFile, FileContent, HostOutcome, RequestResolution, SystemRecord, ToolOutcome,
    TranscriptItem, TurnEntry, TurnStatus, user_message_text,
};

use crate::diff::{HUNK_JOINER, LineWidths, ParsedPatch, counts, line_prefix, line_style, parse};
use crate::file_content::{summary as file_summary, visible_prefix};
use crate::format::{key_field_value, notice_full};
use crate::i18n::{t, tf};
use rikka_tui::highlight::{self, Language};
use rikka_tui::text;
use rikka_tui::theme::Theme;
use rikka_tui::tree;

/// 类型徽章固定五格：前后各一格底色，中间三个大写代号
pub(crate) const BADGE_WIDTH: u16 = 5;
/// 行首状态标记：形状与颜色一起表状态，颜色取工具卡的同一条
const MARK_OK: &str = "✓";
const MARK_ERROR: &str = "✗";
/// 运行中沿用工具卡的实心点
const MARK_RUNNING: &str = "●";
/// 未送达：信封没送到宿主，既不是完成也不是失败，用空集号区分
const MARK_UNDELIVERED: &str = "⊘";
/// 行前缀：缩进 4 格（第 3 格可换成状态标记）+ 徽章 5 格 + 1 格间隔
pub(crate) const ROW_PREFIX: u16 = 4 + BADGE_WIDTH + 1;
/// 展开体的正文列：6 格缩进 + `│` 与一格间隔
pub(crate) const BODY_INDENT: u16 = 8;
/// 展开体上限：再多就折在 12 行内，滚动不需要无界测量
pub(crate) const MAX_BODY_LINES: usize = 12;
/// 轨迹里的子条目只铺这么几行：展开体总共 12 行，树不该把参数与结果挤掉
const MAX_CHILD_LINES: usize = 6;

#[derive(Debug, Clone)]
pub(crate) struct Piece {
    pub text: String,
    pub style: Style,
}

impl Piece {
    fn new(text: impl Into<String>, style: Style) -> Self {
        Self {
            text: text.into(),
            style,
        }
    }
}

fn plain(text: impl Into<String>) -> Piece {
    Piece::new(text, Style::new())
}

const WHITE: Color = Color::Rgb(255, 255, 255);
const INK: Color = Color::Rgb(16, 16, 16);

/// 行首类型徽章：五格色块托三个大写代号
#[derive(Debug, Clone, Copy)]
struct Badge {
    code: &'static str,
    style: Style,
}

#[derive(Debug, Clone, Copy)]
enum Ink {
    /// 深色底：底色不够深时压暗到白字可读
    White,
    /// 按相对亮度在白字与近黑字之间选
    Auto,
}

impl Badge {
    fn new(code: &'static str, background: Color, ink: Ink) -> Self {
        let background = match ink {
            Ink::White => deepen(background),
            Ink::Auto => background,
        };
        let foreground = match ink {
            Ink::White => WHITE,
            Ink::Auto => readable_ink(background),
        };
        Self {
            code,
            style: Style::new().bg(background).fg(foreground).bold(),
        }
    }
}

/// 条目类型 → 代号与底色；底色取主题语义色
fn badge_for(item: &TranscriptItem, theme: Theme) -> Badge {
    match item {
        TranscriptItem::User { .. } => Badge::new("USR", theme.user, Ink::White),
        TranscriptItem::Text { .. } => Badge::new("AST", theme.error, Ink::White),
        TranscriptItem::Thinking { .. } => Badge::new("THK", theme.warning, Ink::Auto),
        TranscriptItem::ToolCall { .. } | TranscriptItem::ToolResult { .. } => {
            Badge::new("TOL", theme.gold, Ink::Auto)
        }
        TranscriptItem::Diff { .. } => Badge::new("DIF", theme.success, Ink::Auto),
        TranscriptItem::Notice { .. } => Badge::new("NTC", theme.muted, Ink::Auto),
        TranscriptItem::Request { .. } => Badge::new("REQ", theme.bullet, Ink::Auto),
        TranscriptItem::Compaction { .. } => Badge::new("CMP", theme.magenta, Ink::Auto),
        TranscriptItem::Image { .. } => Badge::new("IMG", theme.magenta, Ink::Auto),
        TranscriptItem::FileRef { .. } => Badge::new("FIL", theme.markup, Ink::Auto),
        TranscriptItem::FileContent { .. } => Badge::new("FIC", theme.code, Ink::Auto),
        TranscriptItem::Context { .. } => Badge::new("CTX", theme.info, Ink::Auto),
        TranscriptItem::HostCall { .. } => Badge::new("HST", theme.violet, Ink::Auto),
    }
}

/// 亮底用近黑字，暗底用白字；非 RGB 无法推断，按暗底处理
fn readable_ink(background: Color) -> Color {
    match luminance(background) {
        Some(level) if level > 0.19 => INK,
        _ => WHITE,
    }
}

/// 白字要够对比：只压明度，色相与饱和度不动
fn deepen(background: Color) -> Color {
    let Color::Rgb(red, green, blue) = background else {
        return background;
    };
    let (hue, saturation, mut lightness) = to_hsl(red, green, blue);
    for _ in 0..50 {
        if luminance(hsl_to_rgb(hue, saturation, lightness)).is_some_and(|level| level <= 0.16) {
            break;
        }
        lightness = (lightness - 0.02).max(0.0);
    }
    hsl_to_rgb(hue, saturation, lightness)
}

fn luminance(color: Color) -> Option<f32> {
    let Color::Rgb(red, green, blue) = color else {
        return None;
    };
    let linear = |channel: u8| {
        let value = f32::from(channel) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    Some(0.2126 * linear(red) + 0.7152 * linear(green) + 0.0722 * linear(blue))
}

fn to_hsl(red: u8, green: u8, blue: u8) -> (f32, f32, f32) {
    let red = f32::from(red) / 255.0;
    let green = f32::from(green) / 255.0;
    let blue = f32::from(blue) / 255.0;
    let max = red.max(green).max(blue);
    let min = red.min(green).min(blue);
    let lightness = (max + min) / 2.0;
    if (max - min).abs() < f32::EPSILON {
        return (0.0, 0.0, lightness);
    }
    let delta = max - min;
    let saturation = if lightness > 0.5 {
        delta / (2.0 - max - min)
    } else {
        delta / (max + min)
    };
    let hue = if max == red {
        ((green - blue) / delta + if green < blue { 6.0 } else { 0.0 }) / 6.0
    } else if max == green {
        ((blue - red) / delta + 2.0) / 6.0
    } else {
        ((red - green) / delta + 4.0) / 6.0
    };
    (hue, saturation, lightness)
}

fn hsl_to_rgb(hue: f32, saturation: f32, lightness: f32) -> Color {
    if saturation <= f32::EPSILON {
        let value = (lightness * 255.0).round().clamp(0.0, 255.0) as u8;
        return Color::Rgb(value, value, value);
    }
    let high = if lightness < 0.5 {
        lightness * (1.0 + saturation)
    } else {
        lightness + saturation - lightness * saturation
    };
    let low = 2.0 * lightness - high;
    let channel = |mut weight: f32| -> u8 {
        if weight < 0.0 {
            weight += 1.0;
        }
        if weight > 1.0 {
            weight -= 1.0;
        }
        let value = if weight < 1.0 / 6.0 {
            low + (high - low) * 6.0 * weight
        } else if weight < 0.5 {
            high
        } else if weight < 2.0 / 3.0 {
            low + (high - low) * (2.0 / 3.0 - weight) * 6.0
        } else {
            low
        };
        (value * 255.0).round().clamp(0.0, 255.0) as u8
    };
    Color::Rgb(
        channel(hue + 1.0 / 3.0),
        channel(hue),
        channel(hue - 1.0 / 3.0),
    )
}

/// 折叠行；`tail` 是行尾的右对齐片段（时刻与耗时），放不下就整段丢掉
pub(crate) fn row_line(
    item: &TranscriptItem,
    width: u16,
    theme: Theme,
    tail: Option<Vec<Piece>>,
    show_diffs: bool,
) -> Vec<Piece> {
    assemble(
        badge_for(item, theme),
        content(item, theme, show_diffs),
        width,
        tail,
        status_marker(item, theme),
    )
}

/// 系统提示词行：只画首行，展开体走 [`system_body`]
pub(crate) fn system_row(record: &SystemRecord, width: u16, theme: Theme) -> Vec<Piece> {
    assemble(
        Badge::new("SYS", theme.markup, Ink::Auto),
        vec![Piece::new(one_line(&record.text), theme.body())],
        width,
        None,
        None,
    )
}

/// 系统提示词的展开体：全文按当前宽度换行，超上限折在 12 行内
pub(crate) fn system_body(record: &SystemRecord, width: u16, theme: Theme) -> Vec<Vec<Piece>> {
    let mut lines = capped(wrapped(&record.text, width, theme.body()));
    if record.truncated
        && let Some(last) = lines.last_mut().and_then(|line| line.last_mut())
        && !last.text.ends_with('…')
    {
        last.text.push('…');
    }
    lines
}

/// 子条目的一行：`├ ✓ read · README.md`，放不下先丢参数再截名字
fn child_line(child: &TranscriptItem, last: bool, width: u16, theme: Theme) -> Vec<Piece> {
    let mut pieces = vec![plain("  "), Piece::new(tree::guide(&[], last), theme.dim())];
    let TranscriptItem::ToolCall {
        name,
        arguments,
        key_field,
        ..
    } = child
    else {
        return pieces;
    };
    if let Some(marker) = status_marker(child, theme) {
        pieces.push(marker);
    }
    pieces.push(plain(" "));
    pieces.push(Piece::new(name.clone(), theme.tool()));
    pieces.push(Piece::new(" · ", theme.dim()));
    let shown = key_field_value(arguments, key_field.as_deref()).map(|value| value.shown);
    pieces.push(Piece::new(
        one_line(shown.as_deref().unwrap_or(arguments)),
        theme.dim(),
    ));
    let mut out = Vec::new();
    push_fitted(&mut out, pieces, width);
    out
}

/// 行首状态标记：工具调用与宿主调用各有一枚，别的条目没有
fn status_marker(item: &TranscriptItem, theme: Theme) -> Option<Piece> {
    let (glyph, style) = match item {
        TranscriptItem::ToolCall { result, .. } => match result {
            None => (MARK_RUNNING, theme.warning()),
            Some(outcome) if outcome.is_error => (MARK_ERROR, theme.error()),
            Some(_) => (MARK_OK, theme.success()),
        },
        TranscriptItem::HostCall { outcome, .. } => match outcome {
            None => (MARK_RUNNING, theme.warning()),
            Some(HostOutcome::Ok { .. }) => (MARK_OK, theme.success()),
            Some(HostOutcome::Error { .. }) => (MARK_ERROR, theme.error()),
            Some(HostOutcome::Undelivered) => (MARK_UNDELIVERED, theme.dim()),
            // 回放里没有信封可补的调用不表状态，不能声称完成或未送达
            Some(HostOutcome::Replayed) => return None,
        },
        _ => return None,
    };
    Some(Piece::new(glyph, style))
}

/// 一行 = 行首状态标记 + 徽章 + 正文 + 右对齐尾段；宽度不够时先丢尾段，再截正文
fn assemble(
    badge: Badge,
    body: Vec<Piece>,
    width: u16,
    tail: Option<Vec<Piece>>,
    marker: Option<Piece>,
) -> Vec<Piece> {
    let mut pieces = prefix(badge, marker);
    let tail_width = tail.as_ref().map_or(0, |segs| {
        segs.iter()
            .map(|piece| text::width(&piece.text))
            .sum::<u16>()
    });
    let tail = tail.filter(|_| width > ROW_PREFIX.saturating_add(tail_width));
    // 尾段放不下就不占宽度，正文拿回整行
    let (tail_width, gap) = if tail.is_some() {
        (tail_width, 1u16)
    } else {
        (0, 0)
    };
    let room = width.saturating_sub(ROW_PREFIX.saturating_add(tail_width).saturating_add(gap));
    push_fitted(&mut pieces, body, room);
    if let Some(tail) = tail {
        let used = pieces
            .iter()
            .map(|piece| text::width(&piece.text))
            .sum::<u16>();
        let pad = width.saturating_sub(used.saturating_add(tail_width));
        if pad > 0 {
            pieces.push(plain(" ".repeat(usize::from(pad))));
        }
        pieces.extend(tail);
    }
    pieces
}

/// 回合分隔行：`── 第 N 轮 ────`
pub(crate) fn separator(ordinal: usize, turn: &TurnEntry, width: u16, theme: Theme) -> Vec<Piece> {
    let title = if turn.turn.as_str() == "session" {
        t("trajectory.session_turn").to_owned()
    } else {
        tf("trajectory.turn", &[("n", &ordinal.to_string())])
    };
    let mut pieces = vec![
        Piece::new("── ", theme.border()),
        Piece::new(title, theme.accent()),
        Piece::new(" ", theme.border()),
    ];
    let marker = match turn.status {
        TurnStatus::Failed => Some(("✗", theme.error())),
        TurnStatus::Running => Some(("◌", theme.warning())),
        TurnStatus::Completed => None,
    };
    if let Some((glyph, style)) = marker {
        pieces.push(Piece::new(format!("{glyph} "), style));
    }
    let used = pieces
        .iter()
        .map(|piece| text::width(&piece.text))
        .sum::<u16>();
    if width > used {
        pieces.push(Piece::new(
            "─".repeat(usize::from(width - used)),
            theme.border(),
        ));
    }
    pieces
}

/// 展开体能画出来的行；不可展开的返回空
/// `show_diffs` 为假时不画工具调用上的改动段，避免能力位关闭后还露出 diff
/// `syntax` 为假时代码正文一律素色，对应配置里关掉语法高亮
pub(crate) fn body(
    item: &TranscriptItem,
    width: u16,
    theme: Theme,
    show_diffs: bool,
    syntax: bool,
) -> Vec<Vec<Piece>> {
    let lines = match item {
        TranscriptItem::User { text, skills, .. } => {
            let shown = user_message_text(text, skills);
            wrapped(&shown, width, theme.body())
        }
        TranscriptItem::Text { text } => wrapped(text, width, theme.body()),
        TranscriptItem::Thinking { text, .. } => wrapped(text, width, theme.dim()),
        TranscriptItem::ToolCall {
            arguments,
            key_field,
            result,
            diffs,
            file_contents,
            children,
            children_truncated,
            ..
        } => {
            let mut lines = Vec::new();
            if file_contents.is_empty() {
                lines.extend(heading(t("trajectory.detail_args"), theme));
                let shown =
                    key_field_value(arguments, key_field.as_deref()).map(|value| value.shown);
                lines.extend(wrapped(
                    shown.as_deref().unwrap_or(arguments),
                    width,
                    theme.body(),
                ));
            } else {
                lines.extend(heading(t("trajectory.file_content"), theme));
                for file in file_contents {
                    lines.extend(file_content_section(file, width, theme, syntax));
                }
            }
            if show_diffs && !diffs.is_empty() {
                lines.extend(heading(t("trajectory.diff"), theme));
                for file in diffs {
                    lines.extend(diff_section(file, width, theme, syntax));
                }
            }
            // 子代理那一路只铺一行一条，不进展开体：轨迹是索引，展开只服务这一条
            if !children.is_empty() {
                lines.extend(heading(t("trajectory.subagent"), theme));
                let shown = children.len().min(MAX_CHILD_LINES);
                for (index, child) in children.iter().take(MAX_CHILD_LINES).enumerate() {
                    let last = index + 1 == shown;
                    lines.push(child_line(child, last, width, theme));
                }
                let hidden = children.len().saturating_sub(MAX_CHILD_LINES) + *children_truncated;
                if hidden > 0 {
                    let count = hidden.to_string();
                    lines.push(vec![Piece::new(
                        format!("  … {}", tf("chat.subagent_more", &[("count", &count)])),
                        theme.dim(),
                    )]);
                }
            }
            if let Some(ToolOutcome { output, is_error }) = result {
                lines.extend(heading(t("trajectory.detail_result"), theme));
                let style = if *is_error {
                    theme.error()
                } else {
                    theme.dim()
                };
                lines.extend(wrapped(output, width, style));
            }
            lines
        }
        TranscriptItem::FileContent { file } => file_content_section(file, width, theme, syntax),
        TranscriptItem::ToolResult {
            output, is_error, ..
        } => {
            let mut lines = heading(t("trajectory.detail_result"), theme);
            let style = if *is_error {
                theme.error()
            } else {
                theme.dim()
            };
            lines.extend(wrapped(output, width, style));
            lines
        }
        TranscriptItem::Diff { file } if show_diffs => diff_section(file, width, theme, syntax),
        TranscriptItem::Diff { .. } => Vec::new(),
        TranscriptItem::Notice { code, params } => {
            let mut lines = vec![vec![Piece::new(text::truncate(code, width), theme.body())]];
            for (key, value) in params {
                lines.extend(wrapped(&format!("{key}={value}"), width, theme.dim()));
            }
            lines
        }
        TranscriptItem::Request {
            request,
            resolution,
        } => {
            let mut lines = wrapped(&request.body, width, theme.body());
            if let Some(resolution) = resolution {
                let (label, style) = match resolution {
                    RequestResolution::Answered(_) => (t("chat.request_answered"), theme.dim()),
                    RequestResolution::Cancelled(_) => (t("chat.request_cancelled"), theme.error()),
                };
                lines.push(vec![Piece::new(label, style)]);
            }
            lines
        }
        TranscriptItem::Compaction { compaction } => match (&compaction.summary, &compaction.error)
        {
            (_, Some(error)) => wrapped(&error.message, width, theme.error()),
            (Some(summary), None) => wrapped(summary, width, theme.dim()),
            (None, None) => Vec::new(),
        },
        TranscriptItem::Context { source, text } => {
            let mut lines = wrapped(text, width, theme.body());
            let source = source.trim();
            if !source.is_empty() {
                lines.push(vec![Piece::new(
                    format!("{} {source}", t("trajectory.source")),
                    theme.dim(),
                )]);
            }
            lines
        }
        TranscriptItem::HostCall { body, outcome, .. } => {
            let mut lines = Vec::new();
            if !body.trim().is_empty() {
                lines.extend(heading(t("trajectory.detail_body"), theme));
                lines.extend(wrapped(body, width, theme.dim()));
            }
            match outcome {
                Some(HostOutcome::Ok { summary, detail }) => {
                    // 回灌全文比摘要全，展开时铺全文；没有信封就退回摘要
                    let text = detail
                        .as_deref()
                        .filter(|text| !text.trim().is_empty())
                        .unwrap_or(summary);
                    if !text.trim().is_empty() {
                        lines.extend(heading(t("trajectory.detail_result"), theme));
                        lines.extend(wrapped(text.trim_start(), width, theme.dim()));
                    }
                }
                Some(HostOutcome::Error { summary, detail }) if !summary.trim().is_empty() => {
                    lines.extend(heading(t("trajectory.detail_result"), theme));
                    lines.extend(wrapped(summary, width, theme.error()));
                    // 失败原因跟在失败码下面，和对话屏的展开态同序
                    if let Some(detail) = detail.as_deref().filter(|text| !text.trim().is_empty()) {
                        lines.extend(wrapped(detail.trim_start(), width, theme.dim()));
                    }
                }
                _ => {}
            }
            lines
        }
        // 图片只出元信息，文件只是一条路径：都是索引，不需要展开
        TranscriptItem::Image { .. } | TranscriptItem::FileRef { .. } => Vec::new(),
    };
    capped(lines)
}

/// 这一条能不能展开
pub(crate) fn expandable(item: &TranscriptItem) -> bool {
    !matches!(
        item,
        TranscriptItem::Image { .. } | TranscriptItem::FileRef { .. }
    )
}

/// 行首：缩进 4 格里第 3 格可换成状态标记（后面再留一格），随后五格徽章与一格间隔；
/// 选中只靠整行底色，不再画选中标记
fn prefix(badge: Badge, marker: Option<Piece>) -> Vec<Piece> {
    let mut pieces = match marker {
        Some(marker) => vec![plain("  "), marker, plain(" ")],
        None => vec![plain("    ")],
    };
    pieces.push(Piece::new(format!(" {} ", badge.code), badge.style));
    pieces.push(plain(" "));
    pieces
}

/// 按显示宽度补到 `width` 列，超长先截断
pub(crate) fn pad(text: &str, width: u16) -> String {
    let text = text::truncate(text, width);
    let room = usize::from(width.saturating_sub(rikka_tui::text::width(&text)));
    format!("{text}{}", " ".repeat(room))
}

fn content(item: &TranscriptItem, theme: Theme, show_diffs: bool) -> Vec<Piece> {
    match item {
        TranscriptItem::User { text, skills, .. } => {
            vec![Piece::new(
                one_line(&user_message_text(text, skills)),
                theme.body(),
            )]
        }
        TranscriptItem::Text { text } => {
            vec![Piece::new(one_line(text), theme.body())]
        }
        TranscriptItem::Thinking { text, .. } => {
            // 折叠行只留一行正文预览：耗时由思考卡自己交代，轨迹不再重复
            let preview = one_line(text);
            let preview = preview.trim();
            if preview.is_empty() {
                Vec::new()
            } else {
                vec![Piece::new(preview, theme.dim())]
            }
        }
        TranscriptItem::ToolCall {
            name,
            arguments,
            key_field,
            diffs,
            file_contents,
            ..
        } => {
            // 状态由行首标记表达，正文从工具名开始
            let mut pieces = vec![Piece::new(name.clone(), theme.tool())];
            // 正文比原始参数更值得占折叠行；有正文时不再重复参数 JSON
            if !file_contents.is_empty() {
                pieces.push(Piece::new(" · ", theme.dim()));
                pieces.push(Piece::new(
                    file_summary(file_contents, u16::MAX),
                    theme.dim(),
                ));
            } else {
                // 变更结果比原始参数更值得占折叠行：先铺 ± 摘要，宽度够再补参数首行
                if show_diffs && !diffs.is_empty() {
                    pieces.push(Piece::new(" · ", theme.dim()));
                    pieces.extend(diff_summary(diffs, theme));
                }
                let shown =
                    key_field_value(arguments, key_field.as_deref()).map(|value| value.shown);
                pieces.push(Piece::new(" · ", theme.dim()));
                pieces.push(Piece::new(
                    one_line(shown.as_deref().unwrap_or(arguments)),
                    theme.dim(),
                ));
            }
            pieces
        }
        TranscriptItem::ToolResult {
            output, is_error, ..
        } => {
            let style = if *is_error {
                theme.error()
            } else {
                theme.dim()
            };
            vec![Piece::new(one_line(output), style)]
        }
        TranscriptItem::Diff { file } => diff_summary(std::slice::from_ref(file), theme),
        TranscriptItem::FileContent { file } => {
            vec![Piece::new(
                file_summary(std::slice::from_ref(file), u16::MAX),
                theme.dim(),
            )]
        }
        TranscriptItem::Notice { code, params } => {
            vec![Piece::new(
                one_line(&notice_full(code, params)),
                theme.dim(),
            )]
        }
        TranscriptItem::Request {
            request,
            resolution,
        } => {
            let (label, style) = match resolution {
                None => (t("chat.request_pending"), theme.accent()),
                Some(RequestResolution::Answered(_)) => (t("chat.request_answered"), theme.dim()),
                Some(RequestResolution::Cancelled(_)) => {
                    (t("chat.request_cancelled"), theme.error())
                }
            };
            vec![
                Piece::new(one_line(&request.title), theme.body()),
                Piece::new(" · ", theme.dim()),
                Piece::new(label, style),
            ]
        }
        TranscriptItem::Compaction { compaction } => {
            let (state, style) = match compaction.status {
                CompactionStatus::Running => (t("compaction.running"), theme.accent()),
                CompactionStatus::Completed => (t("compaction.completed"), theme.dim()),
                CompactionStatus::Failed => (t("compaction.failed"), theme.error()),
            };
            vec![
                Piece::new(state, style),
                Piece::new(" · ", theme.dim()),
                Piece::new(
                    one_line(compaction.summary.as_deref().unwrap_or("")),
                    theme.dim(),
                ),
            ]
        }
        TranscriptItem::Image { blob } => vec![Piece::new(
            blob.name.clone().unwrap_or_else(|| blob.mime.clone()),
            theme.dim(),
        )],
        TranscriptItem::FileRef { path } => vec![Piece::new(path.clone(), theme.dim())],
        TranscriptItem::Context { text, .. } => vec![Piece::new(one_line(text), theme.body())],
        TranscriptItem::HostCall { tool, body, .. } => {
            let preview = one_line(body);
            // 状态由行首标记表达；工具名与卡片同色
            let mut pieces = vec![Piece::new(tool.clone(), theme.tool())];
            if !preview.is_empty() {
                pieces.push(Piece::new(" · ", theme.dim()));
                pieces.push(Piece::new(preview, theme.dim()));
            }
            pieces
        }
    }
}

fn heading(text: &'static str, theme: Theme) -> Vec<Vec<Piece>> {
    vec![vec![Piece::new(text, theme.gold())]]
}

/// 折叠行只留一行：换行与制表符都压成空格
fn one_line(text: &str) -> String {
    text.replace(['\n', '\r', '\t'], " ")
}

/// 硬换行：tab 与控制字符先规范化，再按列宽切段，每段一个 Piece
fn wrapped(text: &str, width: u16, style: Style) -> Vec<Vec<Piece>> {
    let text = sanitize(text);
    text::wrap_ranges(&text, width)
        .into_iter()
        .map(|range| vec![Piece::new(&text[range], style)])
        .collect()
}

/// 展开体封顶：第 12 行收尾写 `…`
fn capped(mut lines: Vec<Vec<Piece>>) -> Vec<Vec<Piece>> {
    if lines.len() <= MAX_BODY_LINES {
        return lines;
    }
    lines.truncate(MAX_BODY_LINES);
    if let Some(last) = lines.last_mut()
        && let Some(piece) = last.last_mut()
    {
        piece.text.push('…');
    }
    lines
}

/// 折叠行与展开体里的 diff 摘要：单文件给路径与统计，多文件给文件数
fn diff_summary(files: &[DiffFile], theme: Theme) -> Vec<Piece> {
    match files {
        [file] => {
            let (added, removed) = counts(file);
            diff_summary_one(file, added, removed, theme)
        }
        _ => {
            let count = files.len().to_string();
            vec![Piece::new(
                format!(
                    "{}{}",
                    t("chat.diff_header"),
                    tf("chat.diff_files", &[("count", &count)])
                ),
                theme.gold(),
            )]
        }
    }
}

fn diff_summary_one(file: &DiffFile, added: u32, removed: u32, theme: Theme) -> Vec<Piece> {
    vec![
        Piece::new(
            format!("{}{}", t("chat.diff_header"), file.path),
            theme.gold(),
        ),
        Piece::new(format!(" +{added} -{removed}"), theme.dim()),
    ]
}

/// 一份文件正文：路径行 + 带行号的正文；超出行数或字节上限时补省略号
///
/// 只给要显示的那一段分词一次再按行拆开，块注释一类的跨行状态才不断；行号单独一段
fn file_content_section(
    file: &FileContent,
    width: u16,
    theme: Theme,
    syntax: bool,
) -> Vec<Vec<Piece>> {
    const MAX_LINES: usize = 400;
    const MAX_BYTES: usize = 32 * 1024;
    let total = file.text.lines().count();
    let mut out = vec![vec![Piece::new(
        text::truncate(&file.path, width),
        theme.dim(),
    )]];
    if total == 0 {
        if file.truncated {
            out.push(vec![Piece::new("…", theme.dim())]);
        }
        return out;
    }
    let first_line = file.start_line.max(1);
    let last_line = (first_line as usize).saturating_add(total.saturating_sub(1));
    let number_width = last_line.to_string().len().max(3);
    let (text, shown) = visible_prefix(&file.text, MAX_LINES, MAX_BYTES);
    let language = syntax.then(|| highlight::from_path(&file.path)).flatten();
    let spans = highlight::spans_or(&text, language, &theme, theme.body());
    for (index, line_spans) in highlight::split_lines(&spans).into_iter().enumerate() {
        let number = format!("{:>number_width$}  ", first_line as usize + index);
        let mut spans = vec![TextSpan::new(number, theme.dim())];
        spans.extend(line_spans);
        out.extend(text::wrap_spans(&spans, width).into_iter().map(|row| {
            row.into_iter()
                .map(|span| Piece::new(span.text, span.style))
                .collect()
        }));
    }
    if shown < total || file.truncated {
        out.push(vec![Piece::new("…", theme.dim())]);
    }
    out
}

/// 一个文件的改动段：摘要与 patch 共用一次解析结果
fn diff_section(file: &DiffFile, width: u16, theme: Theme, syntax: bool) -> Vec<Vec<Piece>> {
    let parsed = parse(&file.patch, file.status);
    let added = file.additions.unwrap_or(parsed.additions);
    let removed = file.deletions.unwrap_or(parsed.deletions);
    let mut summary = Vec::new();
    push_fitted(
        &mut summary,
        diff_summary_one(file, added, removed, theme),
        width,
    );
    let mut out = vec![summary];
    let language = syntax.then(|| highlight::from_path(&file.path)).flatten();
    out.extend(diff_patch_parsed(&parsed, width, theme, language));
    out
}

/// 一份 patch 的正文行：行号与 `+`/`-` 标记走行色，正文按语言分词后接上
fn diff_patch_parsed(
    parsed: &ParsedPatch,
    width: u16,
    theme: Theme,
    language: Option<Language>,
) -> Vec<Vec<Piece>> {
    let widths = LineWidths::of(parsed);
    let mut out = Vec::new();
    for (hunk_index, hunk) in parsed.hunks.iter().enumerate() {
        if hunk_index > 0 {
            out.push(vec![Piece::new(HUNK_JOINER, theme.dim())]);
        }
        if !hunk.header.is_empty() {
            out.push(vec![Piece::new(
                text::truncate(&hunk.header, width),
                theme.dim(),
            )]);
        }
        for line in &hunk.lines {
            let style = line_style(&theme, line.kind);
            let mut pieces = vec![Piece::new(line_prefix(line, widths), style)];
            pieces.extend(
                highlight::spans_or(&line.text, language, &theme, style)
                    .into_iter()
                    .map(|span| Piece::new(span.text, span.style)),
            );
            let mut fitted = Vec::new();
            push_fitted(&mut fitted, pieces, width);
            out.push(fitted);
        }
    }
    out
}

/// 按剩余宽度铺：整段放不下时留一列给 `…`，后面的不再画
fn push_fitted(out: &mut Vec<Piece>, pieces: Vec<Piece>, room: u16) {
    let total = pieces.iter().fold(0u16, |sum, piece| {
        sum.saturating_add(text::width(&piece.text))
    });
    if room == 0 {
        return;
    }
    if total <= room {
        out.extend(pieces);
        return;
    }
    let mut left = room.saturating_sub(1);
    let mut style = Style::default();
    for piece in pieces {
        if left == 0 {
            style = piece.style;
            break;
        }
        let width = text::width(&piece.text);
        style = piece.style;
        if width <= left {
            left -= width;
            out.push(piece);
            if left == 0 {
                break;
            }
        } else {
            let head = text::head(&piece.text, left);
            if !head.is_empty() {
                out.push(Piece::new(head, piece.style));
            }
            break;
        }
    }
    out.push(Piece::new(text::ELLIPSIS, style));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{Lang, set_language};

    fn theme() -> Theme {
        Theme::purple()
    }

    fn line_text(pieces: &[Piece]) -> String {
        pieces.iter().map(|piece| piece.text.as_str()).collect()
    }

    /// 轨迹屏的 diff 与卡片同源：行号与标记走行色，关键字换成语法色
    #[test]
    fn a_trajectory_diff_line_highlights_the_body_behind_its_marker() {
        use tui_model::DiffStatus;
        let file = DiffFile {
            path: "src/main.rs".to_owned(),
            patch: "@@ -1 +1 @@\n-let a = 1;\n+let b = 2;".to_owned(),
            status: DiffStatus::Modified,
            additions: Some(1),
            deletions: Some(1),
            truncated: false,
        };
        let lines = diff_section(&file, 80, theme(), true);
        let added = lines
            .iter()
            .find(|pieces| line_text(pieces).contains("+let b = 2;"))
            .expect("added row");
        let marker = added
            .iter()
            .find(|piece| piece.text.ends_with('+'))
            .expect("marker piece");
        assert_eq!(marker.style.fg, Some(theme().accent), "标记保持增行色");
        let keyword = added
            .iter()
            .find(|piece| piece.text == "let")
            .expect("keyword piece");
        assert_eq!(keyword.style.fg, Some(theme().syntax_keyword));
    }

    /// 文件正文整份分词后按行拆：跨行的块注释在轨迹屏里也是注释色
    #[test]
    fn a_trajectory_file_section_highlights_and_keeps_the_block_comment() {
        let file = FileContent {
            path: "snake.py".to_owned(),
            text: "def run(n):\n    # 说明\n    return n\n".to_owned(),
            start_line: 1,
            truncated: false,
        };
        let lines = file_content_section(&file, 60, theme(), true);
        let call = lines
            .iter()
            .find(|pieces| line_text(pieces).contains("def run"))
            .expect("def row");
        assert!(line_text(call).starts_with("  1  def run"), "行号在前");
        let keyword = call
            .iter()
            .find(|piece| piece.text == "def")
            .expect("keyword piece");
        assert_eq!(keyword.style.fg, Some(theme().syntax_keyword));
        let comment_row = lines
            .iter()
            .find(|pieces| line_text(pieces).contains("说明"))
            .expect("comment row");
        let comment = comment_row
            .iter()
            .find(|piece| piece.text.contains("说明"))
            .expect("comment piece");
        assert_eq!(comment.style.fg, Some(theme().syntax_comment));
    }

    #[test]
    fn a_collapsed_tool_row_keeps_one_line() {
        let item = TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "read".to_owned(),
            arguments: "{\n  \"path\": \"a\"\n}".to_owned(),
            key_field: None,
            result: None,
            diffs: Vec::new(),
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        };
        let pieces = row_line(&item, 40, theme(), None, true);
        let line = line_text(&pieces);
        assert!(!line.contains('\n'), "折叠行不能带换行: {line}");
        assert!(line.contains("read"));
    }

    #[test]
    fn a_tool_name_takes_the_same_color_as_the_card() {
        let tool = TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "shell".to_owned(),
            arguments: "{}".to_owned(),
            key_field: None,
            result: None,
            diffs: Vec::new(),
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        };
        let pieces = content(&tool, theme(), true);
        assert_eq!(pieces[0].text, "shell");
        assert_eq!(pieces[0].style.fg, Some(theme().tool), "工具名取亮橙");

        let host = TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "echo".to_owned(),
            body: String::new(),
            outcome: None,
        };
        let pieces = content(&host, theme(), true);
        assert_eq!(pieces[0].text, "echo");
        assert_eq!(pieces[0].style.fg, Some(theme().tool), "宿主工具名同色");
    }

    fn tool_row(result: Option<ToolOutcome>) -> TranscriptItem {
        TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "shell".to_owned(),
            arguments: "{\"command\":\"ls\"}".to_owned(),
            key_field: None,
            result,
            diffs: Vec::new(),
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        }
    }

    fn host_row(outcome: Option<HostOutcome>) -> TranscriptItem {
        TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "echo".to_owned(),
            body: "hi".to_owned(),
            outcome,
        }
    }

    fn child_row(
        call_id: &str,
        name: &str,
        path: &str,
        result: Option<ToolOutcome>,
    ) -> TranscriptItem {
        TranscriptItem::ToolCall {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            arguments: format!("{{\"path\":\"{path}\"}}"),
            key_field: Some("path".to_owned()),
            result,
            diffs: Vec::new(),
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        }
    }

    /// 子代理那一路在轨迹里也看得见：一行一条，最多六行，其余只报数
    #[test]
    fn a_subagent_body_lists_a_few_children_and_counts_the_rest() {
        set_language(Lang::ZhCn);
        let theme = theme();
        let mut children = Vec::new();
        for index in 0..8 {
            let result = (index == 7).then(|| ToolOutcome {
                output: "ok".to_owned(),
                is_error: false,
            });
            children.push(child_row(
                &format!("c-{index}"),
                "read",
                &format!("f{index}.rs"),
                result,
            ));
        }
        let item = TranscriptItem::ToolCall {
            call_id: "c-parent".to_owned(),
            name: "subagent".to_owned(),
            arguments: "{\"description\":\"探索\"}".to_owned(),
            key_field: None,
            result: Some(ToolOutcome {
                output: "结论".to_owned(),
                is_error: false,
            }),
            diffs: Vec::new(),
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children,
            children_truncated: 0,
        };
        let text = body(&item, 80, theme, false, true)
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(t("trajectory.subagent")), "{text}");
        assert!(
            text.contains("├ ● read · \"f0.rs\""),
            "运行中的子条目: {text}"
        );
        assert!(text.contains("f5.rs"), "前六条都铺出来: {text}");
        assert!(!text.contains("f6.rs"), "第七条起只报数: {text}");
        assert!(text.contains("还有 2 步"), "{text}");
        assert!(
            text.contains(t("trajectory.detail_result")),
            "结果仍在: {text}"
        );

        // 条数没到上限、被配额挡掉的那些也要报数，不能按行数差算
        let mut few = Vec::new();
        for index in 0..2 {
            few.push(child_row(
                &format!("d-{index}"),
                "list",
                &format!("d{index}"),
                None,
            ));
        }
        let capped = TranscriptItem::ToolCall {
            call_id: "c-capped".to_owned(),
            name: "subagent".to_owned(),
            arguments: "{}".to_owned(),
            key_field: None,
            result: None,
            diffs: Vec::new(),
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: few,
            children_truncated: 5,
        };
        let text = body(&capped, 80, theme, false, true)
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("d0"), "{text}");
        assert!(text.contains("还有 5 步"), "{text}");
    }

    #[test]
    fn tool_rows_put_status_in_the_left_gutter() {
        let theme = theme();
        let cases = [
            (None, MARK_RUNNING, theme.warning),
            (
                Some(ToolOutcome {
                    output: "ok".to_owned(),
                    is_error: false,
                }),
                MARK_OK,
                theme.success,
            ),
            (
                Some(ToolOutcome {
                    output: "boom".to_owned(),
                    is_error: true,
                }),
                MARK_ERROR,
                theme.error,
            ),
        ];
        for (result, glyph, color) in cases {
            let item = tool_row(result);
            let pieces = row_line(&item, 40, theme, None, true);
            let line = line_text(&pieces);
            assert_eq!(pieces[0].text, "  ", "行首要先留两格缩进: {line}");
            assert_eq!(pieces[1].text, glyph, "行首缺状态标记: {line}");
            assert_eq!(pieces[1].style.fg, Some(color), "标记取卡片点色: {line}");
            assert_eq!(pieces[2].text, " ", "标记后要留一格: {line}");
            assert_eq!(pieces[3].text, " TOL ", "徽章位置不能变: {line}");
            assert!(text::width(&line) <= 40, "标记不能撑破列宽: {line}");
        }
    }

    #[test]
    fn host_rows_mark_undelivered_and_leave_replayed_unmarked() {
        let theme = theme();
        let pieces = row_line(
            &host_row(Some(HostOutcome::Undelivered)),
            40,
            theme,
            None,
            true,
        );
        let line = line_text(&pieces);
        assert_eq!(pieces[1].text, MARK_UNDELIVERED, "{line}");
        assert_eq!(pieces[1].style.fg, Some(theme.muted), "{line}");
        assert!(
            !line.contains(t("chat.host_undelivered")),
            "未送达只用标记: {line}"
        );

        let pieces = row_line(
            &host_row(Some(HostOutcome::Replayed)),
            40,
            theme,
            None,
            true,
        );
        assert_eq!(pieces[0].text, "    ", "回放没有信封就不表状态");
    }

    #[test]
    fn every_status_marker_is_one_cell_wide() {
        for glyph in [MARK_OK, MARK_ERROR, MARK_RUNNING, MARK_UNDELIVERED] {
            assert_eq!(text::width(glyph), 1, "{glyph} 要占一格");
        }
    }

    #[test]
    fn a_collapsed_thinking_row_keeps_one_preview_line_without_the_duration() {
        let item = TranscriptItem::Thinking {
            text: "先看投影\n再核对帧".to_owned(),
            segment: "seg-1".to_owned(),
            elapsed_ms: Some(42_000),
        };
        let line = line_text(&row_line(&item, 80, theme(), None, true));
        assert!(!line.contains('\n'), "折叠行不能带换行: {line}");
        assert!(
            !line.contains("42s"),
            "耗时交给思考卡，轨迹行不重复: {line}"
        );
        assert!(line.contains("先看投影 再核对帧"), "换行压成空格: {line}");
    }

    #[test]
    fn an_empty_thinking_text_leaves_no_content() {
        let item = TranscriptItem::Thinking {
            text: " \n".to_owned(),
            segment: "seg-1".to_owned(),
            elapsed_ms: Some(42_000),
        };
        assert!(content(&item, theme(), true).is_empty(), "空正文不占位");
    }

    #[test]
    fn a_key_field_replaces_the_raw_arguments_in_both_states() {
        let item = TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "edit".to_owned(),
            arguments: "{\"path\":\"src/main.rs\",\"old\":\"a\"}".to_owned(),
            key_field: Some("path".to_owned()),
            result: None,
            diffs: Vec::new(),
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        };
        let collapsed = line_text(&row_line(&item, 80, theme(), None, true));
        assert!(collapsed.contains("\"src/main.rs\""), "{collapsed}");
        assert!(!collapsed.contains("\"path\""), "{collapsed}");
        let opened = body(&item, 80, theme(), true, true)
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(opened.contains("\"src/main.rs\""), "{opened}");
        assert!(!opened.contains("\"path\""), "{opened}");
    }

    #[test]
    fn a_row_never_exceeds_the_column_width() {
        let item = TranscriptItem::Text {
            text: "很长的一段正文".repeat(20),
        };
        for width in [11u16, 20, 34, 60] {
            let pieces = row_line(&item, width, theme(), None, true);
            assert!(
                text::width(&line_text(&pieces)) <= width,
                "宽度 {width} 被撑破: {}",
                line_text(&pieces)
            );
        }
    }

    #[test]
    fn the_badge_is_five_cells_in_both_languages() {
        let item = TranscriptItem::Text {
            text: "hello ".repeat(20),
        };
        for language in [Lang::ZhCn, Lang::EnUs] {
            set_language(language);
            for width in [11u16, 20, 34, 60] {
                let pieces = row_line(&item, width, theme(), None, true);
                assert_eq!(text::width(&pieces[1].text), BADGE_WIDTH, "徽章固定五格");
                assert_eq!(pieces[1].text, " AST ", "代号不随语言变");
                assert!(
                    text::width(&line_text(&pieces)) <= width,
                    "宽度 {width} 被撑破: {}",
                    line_text(&pieces)
                );
            }
        }
        set_language(Lang::ZhCn);
    }

    #[test]
    fn the_user_badge_keeps_white_letters() {
        let theme = Theme::dark();
        let user = Badge::new("USR", theme.user, Ink::White);
        assert_eq!(user.style.fg, Some(WHITE));
        assert_ne!(user.style.bg, Some(theme.user), "亮蓝要压暗到白字可读");
        let tool = Badge::new("TOL", theme.gold, Ink::Auto);
        assert_eq!(tool.style.fg, Some(INK), "亮黄底用近黑字");
    }

    #[test]
    fn the_expanded_body_is_capped() {
        let item = TranscriptItem::ToolResult {
            call_id: "c-1".to_owned(),
            output: (0..40)
                .map(|index| format!("line {index}"))
                .collect::<Vec<_>>()
                .join("\n"),
            is_error: false,
        };
        let lines = body(&item, 20, theme(), true, true);
        assert_eq!(lines.len(), MAX_BODY_LINES);
        assert!(line_text(lines.last().unwrap()).ends_with('…'));
    }

    #[test]
    fn a_system_row_folds_to_one_line_and_wraps_in_full() {
        let record = SystemRecord {
            text: "first line\nsecond line".to_owned(),
            at_ms: None,
            truncated: false,
        };
        let line = line_text(&system_row(&record, 40, theme()));
        assert!(!line.contains('\n'), "折叠行不能带换行: {line}");
        assert!(
            line.contains("first line second line"),
            "换行压成空格: {line}"
        );
        // 窄列截断，但仍是一行
        let narrow = line_text(&system_row(&record, 20, theme()));
        assert!(!narrow.contains('\n'));
        assert!(narrow.starts_with("     SYS"), "{narrow}");
        assert_eq!(system_body(&record, 20, theme()).len(), 2);
    }

    #[test]
    fn a_truncated_system_prompt_ends_with_an_ellipsis() {
        let record = SystemRecord {
            text: "切掉一半的提示词".to_owned(),
            at_ms: None,
            truncated: true,
        };
        let body = system_body(&record, 40, theme());
        assert!(line_text(body.last().unwrap()).ends_with('…'));
    }

    #[test]
    fn a_context_body_names_its_source() {
        let item = TranscriptItem::Context {
            source: "system_reminder".to_owned(),
            text: "先读投影".to_owned(),
        };
        let lines = body(&item, 30, theme(), true, true);
        assert_eq!(line_text(&lines[0]), "先读投影");
        let last = line_text(lines.last().unwrap());
        assert!(last.contains("system_reminder"), "展开体要标来源: {last}");
    }

    #[test]
    fn a_turn_separator_fills_the_width() {
        let mut turn = TurnEntry::new(tui_model::TurnId::new("t-1"));
        turn.status = TurnStatus::Failed;
        let pieces = separator(1, &turn, 30, theme());
        assert_eq!(text::width(&line_text(&pieces)), 30);
        assert!(line_text(&pieces).contains('✗'));
    }

    #[test]
    fn a_host_call_folds_to_the_tool_and_preview_and_opens_the_raw_body() {
        let item = TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "echo".to_owned(),
            body: "first line\nsecond line".to_owned(),
            outcome: None,
        };
        let line = line_text(&row_line(&item, 60, theme(), None, true));
        assert!(!line.contains('\n'), "折叠行不能带换行: {line}");
        assert!(line.contains("echo"), "折叠行缺工具名: {line}");
        assert!(
            line.trim_start().starts_with(MARK_RUNNING),
            "行首缺运行中标记: {line}"
        );
        assert!(
            line.contains("first line second line"),
            "预览要压成一行: {line}"
        );
        assert!(expandable(&item), "宿主调用要能展开");
        let lines = body(&item, 60, theme(), true, true);
        assert_eq!(lines.len(), 3, "调用体带小标题、保留原始换行");
        assert_eq!(line_text(&lines[1]), "first line");
        assert_eq!(line_text(&lines[2]), "second line");
    }

    #[test]
    fn a_settled_host_call_shows_its_result_under_the_body() {
        let item = TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "echo".to_owned(),
            body: "hi".to_owned(),
            outcome: Some(HostOutcome::Ok {
                summary: "回路是通的".to_owned(),
                detail: None,
            }),
        };
        let line = line_text(&row_line(&item, 60, theme(), None, true));
        assert!(line.contains(MARK_OK), "{line}");
        let lines = body(&item, 60, theme(), true, true);
        assert_eq!(line_text(&lines[2]), t("trajectory.detail_result"));
        assert_eq!(line_text(&lines[3]), "回路是通的");
    }

    #[test]
    fn a_host_result_with_an_envelope_shows_the_whole_text() {
        let item = TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "get_svg_viewer_guide_line".to_owned(),
            body: "hi".to_owned(),
            outcome: Some(HostOutcome::Ok {
                summary: "# Visualizer Core Design System".to_owned(),
                detail: Some("# Visualizer Core Design System\nsecond line".to_owned()),
            }),
        };
        let lines = body(&item, 60, theme(), true, true);
        assert_eq!(line_text(&lines[2]), t("trajectory.detail_result"));
        assert_eq!(line_text(&lines[3]), "# Visualizer Core Design System");
        assert_eq!(line_text(&lines[4]), "second line", "展开态要铺全文");
    }

    #[test]
    fn a_failed_host_result_shows_the_code_then_the_reason() {
        let item = TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "echo".to_owned(),
            body: String::new(),
            outcome: Some(HostOutcome::Error {
                summary: "svg.rejected".to_owned(),
                detail: Some("原因一\n原因二".to_owned()),
            }),
        };
        let lines = body(&item, 60, theme(), true, true);
        assert_eq!(line_text(&lines[0]), t("trajectory.detail_result"));
        assert_eq!(line_text(&lines[1]), "svg.rejected");
        assert_eq!(line_text(&lines[2]), "原因一");
        assert_eq!(line_text(&lines[3]), "原因二");
    }

    #[test]
    fn empty_host_sections_do_not_get_headings() {
        let blank = TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "echo".to_owned(),
            body: " \n".to_owned(),
            outcome: Some(HostOutcome::Ok {
                summary: "  ".to_owned(),
                detail: None,
            }),
        };
        assert!(
            body(&blank, 60, theme(), true, true).is_empty(),
            "空载荷与空结果都不该留标题"
        );

        let result_only = TranscriptItem::HostCall {
            id: "t-1:0".to_owned(),
            tool: "echo".to_owned(),
            body: String::new(),
            outcome: Some(HostOutcome::Ok {
                summary: "回路是通的".to_owned(),
                detail: None,
            }),
        };
        let lines = body(&result_only, 60, theme(), true, true);
        assert_eq!(lines.len(), 2, "没有正文时只画结果");
        assert_eq!(line_text(&lines[0]), t("trajectory.detail_result"));
    }

    fn diff_file(patch: &str) -> DiffFile {
        DiffFile {
            path: "src/main.rs".to_owned(),
            patch: patch.to_owned(),
            status: tui_model::DiffStatus::Modified,
            additions: Some(1),
            deletions: Some(1),
            truncated: false,
        }
    }

    fn written_file(text: &str) -> FileContent {
        FileContent {
            path: "snake.py".to_owned(),
            text: text.to_owned(),
            start_line: 1,
            truncated: false,
        }
    }

    fn read_file(text: &str, start_line: u32) -> FileContent {
        FileContent {
            path: "src/big.rs".to_owned(),
            text: text.to_owned(),
            start_line,
            truncated: true,
        }
    }

    #[test]
    fn a_read_card_numbers_from_the_real_offset_and_marks_truncation() {
        let item = TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "read".to_owned(),
            arguments: "{\"path\":\"src/big.rs\",\"offset\":100}".to_owned(),
            key_field: None,
            result: None,
            diffs: Vec::new(),
            file_contents: vec![read_file("first\nsecond", 100)],
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        };
        let collapsed = line_text(&row_line(&item, 80, theme(), None, true));
        assert!(collapsed.contains("100-101 行"), "{collapsed}");
        assert!(collapsed.contains("已截断"), "{collapsed}");

        let lines = body(&item, 80, theme(), true, true);
        let text = lines
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("100  first"), "{text}");
        assert!(text.contains("101  second"), "{text}");
        assert!(
            text.ends_with('…'),
            "paged content leaves an ellipsis: {text}"
        );
    }

    #[test]
    fn a_write_card_shows_content_and_hides_raw_arguments() {
        let item = TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "write".to_owned(),
            arguments: "{\"path\":\"snake.py\",\"content\":\"print(1)\\nprint(2)\"}".to_owned(),
            key_field: None,
            result: None,
            diffs: Vec::new(),
            file_contents: vec![written_file("print(1)\nprint(2)\n")],
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        };
        let collapsed = line_text(&row_line(&item, 60, theme(), None, true));
        assert!(collapsed.contains("snake.py"), "{collapsed}");
        assert!(collapsed.contains("2 行"), "{collapsed}");
        assert!(
            !collapsed.contains("\\n"),
            "有正文时不再铺原始参数 JSON: {collapsed}"
        );

        let lines = body(&item, 60, theme(), true, true);
        let text = lines
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(t("trajectory.file_content")), "{text}");
        assert!(text.contains("snake.py"), "{text}");
        assert!(text.contains("  1  print(1)"), "{text}");
        assert!(text.contains("  2  print(2)"), "{text}");
        assert!(
            !text.contains(t("trajectory.detail_args")),
            "正文取代参数，不应再画参数标题: {text}"
        );
        let without_diff = body(&item, 60, theme(), false, true);
        let without_diff = without_diff
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            without_diff.contains("  1  print(1)"),
            "文件正文不受 chat.diff 影响: {without_diff}"
        );
    }

    #[test]
    fn a_tool_diff_uses_the_shared_hunk_and_number_model() {
        let item = TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "edit".to_owned(),
            arguments: "{}".to_owned(),
            key_field: None,
            result: None,
            diffs: vec![diff_file(
                "@@ -1,3 +1,3 @@ fn main\n context\n-old\n+new\n tail",
            )],
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        };
        let lines = body(&item, 80, theme(), true, true);
        let text = lines
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains(t("trajectory.diff")), "{text}");
        assert!(text.contains("@@ -1,3 +1,3 @@ fn main"), "{text}");
        assert!(text.contains("2   -old"), "{text}");
        assert!(text.contains("  2 +new"), "{text}");
        assert!(text.contains("1 1  context"), "{text}");
    }

    #[test]
    fn a_standalone_diff_uses_the_same_summary_and_lines() {
        let item = TranscriptItem::Diff {
            file: diff_file("@@ -1 +1 @@\n-old\n+new"),
        };
        let lines = body(&item, 80, theme(), true, true);
        let text = lines
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("± src/main.rs +1 -1"), "{text}");
        assert!(text.contains("@@ -1 +1 @@"), "{text}");
        assert!(text.contains("-old") && text.contains("+new"), "{text}");
    }

    #[test]
    fn the_diff_capability_hides_the_whole_diff_section() {
        let item = TranscriptItem::ToolCall {
            call_id: "c-1".to_owned(),
            name: "edit".to_owned(),
            arguments: "{}".to_owned(),
            key_field: None,
            result: None,
            diffs: vec![diff_file("@@ -1 +1 @@\n-old\n+new")],
            file_contents: Vec::new(),
            images: Vec::new(),
            progress: None,
            children: Vec::new(),
            children_truncated: 0,
        };
        let text = body(&item, 80, theme(), false, true)
            .iter()
            .map(|line| line_text(line))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!text.contains(t("trajectory.diff")), "{text}");
        assert!(!text.contains("-old") && !text.contains("+new"), "{text}");
    }
}
