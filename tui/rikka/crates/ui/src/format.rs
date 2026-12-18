//! 正文里的零散格式化：截断预览、关键字段、文案、时长与错误码

use std::collections::BTreeMap;

use tui_model::{ErrorCode, GoalPhase, GoalProgress, GoalState};
use tui_render::Style;
use tui_shell::{HostOutcome, ToolOutcome};

use crate::i18n::{t, tf};
use rikka_tui::theme::Theme;

pub(crate) fn tool_status(result: Option<&ToolOutcome>, theme: &Theme) -> (&'static str, Style) {
    match result {
        None => (t("chat.tool_running"), theme.warning()),
        Some(outcome) if outcome.is_error => (t("chat.tool_error"), theme.error()),
        Some(_) => (t("chat.tool_ok"), theme.success()),
    }
}

/// 关键字段命中的两副面孔：`text` 是原值，`shown` 是上卡用的展示值
pub(crate) struct KeyField {
    pub text: String,
    pub shown: String,
}

/// 关键字段：`arguments` 是 JSON 对象且该字段为字符串、数字、布尔，或这三类
/// 组成的非空数组时返回。字符串的展示值按 JSON 转义后再套双引号，数字与布尔
/// 保留字面量；数组逐项处理并用 `, ` 连接。未声明、解析失败、字段缺失或类型
/// 不支持都返回 `None`，调用方回退展示参数原文
pub(crate) fn key_field_value(arguments: &str, key_field: Option<&str>) -> Option<KeyField> {
    let field = key_field?;
    let value: serde_json::Value = serde_json::from_str(arguments).ok()?;
    match value.get(field)? {
        serde_json::Value::Array(items) => {
            let mut texts = Vec::with_capacity(items.len());
            let mut shown = Vec::with_capacity(items.len());
            for item in items {
                let item = scalar(item)?;
                texts.push(item.text);
                shown.push(item.shown);
            }
            (!texts.is_empty()).then(|| KeyField {
                text: texts.join(", "),
                shown: shown.join(", "),
            })
        }
        other => scalar(other),
    }
}

fn scalar(value: &serde_json::Value) -> Option<KeyField> {
    match value {
        serde_json::Value::String(text) => Some(KeyField {
            text: text.clone(),
            shown: serde_json::Value::String(text.clone()).to_string(),
        }),
        serde_json::Value::Number(number) => {
            let text = number.to_string();
            Some(KeyField {
                shown: text.clone(),
                text,
            })
        }
        serde_json::Value::Bool(boolean) => {
            let text = boolean.to_string();
            Some(KeyField {
                shown: text.clone(),
                text,
            })
        }
        _ => None,
    }
}

/// 宿主调用与工具卡共用措辞；未送达单独一条，别让它看起来像执行过。
/// 仍停在回放、没有信封可补的调用不显示状态，不能声称完成或未送达
pub(crate) fn host_status(
    outcome: Option<&HostOutcome>,
    theme: &Theme,
) -> Option<(&'static str, Style)> {
    match outcome {
        None => Some((t("chat.tool_running"), theme.warning())),
        Some(HostOutcome::Ok { .. }) => Some((t("chat.tool_ok"), theme.success())),
        Some(HostOutcome::Error { .. }) => Some((t("chat.tool_error"), theme.error())),
        Some(HostOutcome::Undelivered) => Some((t("chat.host_undelivered"), theme.dim())),
        Some(HostOutcome::Replayed) => None,
    }
}

/// 折叠行的译文：只留自己的措辞，上游原文交给 [`notice_detail`] 展开后看；
/// 未知 code 原样显示
pub(crate) fn notice_text(code: &str, params: &BTreeMap<String, String>) -> String {
    let param = |name: &str| params.get(name).map(String::as_str).unwrap_or("");
    match code {
        "shell.history_unavailable" => t("notice.history_unavailable").to_owned(),
        "rcip.unclosed" => t("notice.rcip_unclosed").to_owned(),
        "rcip.malformed" => t("notice.rcip_malformed").to_owned(),
        "opencode.retry" => {
            let attempt = param("attempt");
            if attempt.is_empty() {
                t("notice.retry_plain").to_owned()
            } else {
                tf("notice.retry", &[("attempt", attempt)])
            }
        }
        "opencode.skill" if !param("name").is_empty() => {
            tf("notice.skill", &[("name", param("name"))])
        }
        "opencode.shell" => match param("stage") {
            "started" => t("notice.shell_started").to_owned(),
            "ended" => t("notice.shell_ended").to_owned(),
            _ => code.to_owned(),
        },
        "opencode.inbox" => match param("stage") {
            "cancelled" => t("notice.inbox_cancelled").to_owned(),
            _ => code.to_owned(),
        },
        "opencode.form" if !param("error").is_empty() => t("notice.form_unmappable").to_owned(),
        "opencode.form" => tf("notice.form", &[("text", param("text"))]),
        "opencode.history_failed" => t("notice.history_failed").to_owned(),
        "opencode.synthetic" => t("notice.synthetic").to_owned(),
        other => other.to_owned(),
    }
}

/// 上游原文：错误原因、校验错误、注入正文等。折叠行不显示，点开或轨迹屏才铺开
pub(crate) fn notice_detail(code: &str, params: &BTreeMap<String, String>) -> Option<String> {
    let key = match code {
        "opencode.retry" | "opencode.history_failed" => "message",
        "opencode.form" => "error",
        "opencode.synthetic" => "text",
        _ => return None,
    };
    let detail = params.get(key)?;
    (!detail.trim().is_empty()).then(|| detail.clone())
}

/// 轨迹屏的一行：译文接原文，结论与原因都在同一行
pub(crate) fn notice_full(code: &str, params: &BTreeMap<String, String>) -> String {
    let text = notice_text(code, params);
    match notice_detail(code, params) {
        Some(detail) => format!(
            "{text}{}",
            tf("notice.reason", &[("detail", detail.as_str())])
        ),
        None => text,
    }
}

/// 思考标题的耗时后缀：` 2s`。耗时只认适配器给的值，前端不自己计时；没回填就用省略号占位
pub(super) fn duration_suffix(elapsed_ms: Option<u64>) -> String {
    match elapsed_ms {
        Some(elapsed_ms) => format!(" {}", format_duration(elapsed_ms)),
        None => "…".to_owned(),
    }
}

pub(crate) fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        return t("time.duration_under_second").to_owned();
    }
    let seconds = ms / 1000;
    let hours = seconds / 3600;
    let minutes = seconds % 3600 / 60;
    let seconds = seconds % 60;
    if hours > 0 {
        tf(
            "time.duration_hour_minute",
            &[("h", &hours.to_string()), ("m", &minutes.to_string())],
        )
    } else if minutes > 0 {
        tf(
            "time.duration_minute_second",
            &[("m", &minutes.to_string()), ("s", &seconds.to_string())],
        )
    } else {
        tf("time.duration_second", &[("s", &seconds.to_string())])
    }
}

/// 阶段名：适配器给了 `label` 就盖掉本地化，前端只提供缺省词
pub(crate) fn goal_phase(goal: &GoalState) -> &str {
    goal.label.as_deref().unwrap_or_else(|| match goal.phase {
        GoalPhase::Active => t("goal.phase_active"),
        GoalPhase::Paused => t("goal.phase_paused"),
        GoalPhase::Blocked => t("goal.phase_blocked"),
        GoalPhase::Complete => t("goal.phase_complete"),
    })
}

/// 进度：轮次带 `r` 前缀，预算走 `12.3k/50k`，两形态一眼能分开
fn goal_progress(progress: GoalProgress) -> String {
    match progress {
        GoalProgress::Rounds { started, max: None } => format!("r{started}"),
        GoalProgress::Rounds {
            started,
            max: Some(max),
        } => format!("r{started}/{max}"),
        GoalProgress::Budget {
            tokens_used,
            token_budget,
            time_used_s,
        } => {
            let mut text = match token_budget {
                Some(budget) => format!("{}/{}", compact_count(tokens_used), compact_count(budget)),
                None => compact_count(tokens_used),
            };
            if let Some(seconds) = time_used_s {
                text.push_str(" · ");
                text.push_str(&format_duration(seconds * 1000));
            }
            text
        }
    }
}

/// 目标行的一段属于哪一类：芯片按类上色，toast 只取文字
#[derive(Clone, Copy)]
pub(crate) enum GoalRole {
    Phase,
    Progress,
    Objective,
    Reason,
}

/// 目标行的有序段：阶段、进度（可选）、目标、原因（可选）。取舍与顺序只在这里定
pub(crate) fn goal_segments(goal: &GoalState) -> Vec<(GoalRole, String)> {
    let mut segments = vec![(GoalRole::Phase, goal_phase(goal).to_owned())];
    if let Some(progress) = goal.progress {
        segments.push((GoalRole::Progress, goal_progress(progress)));
    }
    segments.push((GoalRole::Objective, goal.objective.clone()));
    if let Some(reason) = &goal.reason {
        segments.push((GoalRole::Reason, reason.clone()));
    }
    segments
}

/// `/goal` 的一行回执：阶段、进度、目标，`reason` 垫在最后
pub(crate) fn goal_summary(goal: Option<&GoalState>) -> String {
    let Some(goal) = goal else {
        return t("goal.none").to_owned();
    };
    let mut text = String::from("◎ goal ");
    for (index, (_, part)) in goal_segments(goal).into_iter().enumerate() {
        if index > 0 {
            text.push_str(" · ");
        }
        text.push_str(&part);
    }
    text
}

/// 大数缩写：`999`、`12.3k`、`1.5m`；k 段四舍五入满 1m 就换单位，整千整百万不留 `.0`
fn compact_count(value: u64) -> String {
    if value < 1_000 {
        return value.to_string();
    }
    let (scaled, suffix) = if value < 999_500 {
        (value as f64 / 1_000.0, "k")
    } else {
        (value as f64 / 1_000_000.0, "m")
    };
    let text = if scaled >= 100.0 {
        format!("{scaled:.0}")
    } else {
        format!("{scaled:.1}")
    };
    let text = text.strip_suffix(".0").unwrap_or(&text);
    format!("{text}{suffix}")
}

/// token 数的紧凑显示：不足 10k 原样，10k 起用 `k`，10M 起用 `M`，保留一位小数
pub(crate) fn compact_tokens(value: u64) -> String {
    if value < 10_000 {
        return value.to_string();
    }
    let (scaled, suffix) = if value < 10_000_000 {
        (value as f64 / 1_000.0, "k")
    } else {
        (value as f64 / 1_000_000.0, "M")
    };
    let text = format!("{scaled:.1}");
    let text = text.strip_suffix(".0").unwrap_or(&text);
    format!("{text}{suffix}")
}

pub(super) fn preview(text: &str, max_lines: usize, max_chars: usize) -> String {
    let mut out = String::new();
    for (index, line) in text.lines().take(max_lines).enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    let truncated_lines = text.lines().count() > max_lines;
    let mut chars = out.chars();
    let clipped: String = chars.by_ref().take(max_chars).collect();
    let truncated_chars = chars.next().is_some();
    if truncated_lines || truncated_chars {
        format!("{clipped}…")
    } else {
        clipped
    }
}

pub(super) fn code_label(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::Auth => "auth",
        ErrorCode::RateLimit => "rate_limit",
        ErrorCode::ContextOverflow => "context_overflow",
        ErrorCode::Cancelled => "cancelled",
        ErrorCode::ToolFailed => "tool_failed",
        ErrorCode::Protocol => "protocol",
        ErrorCode::Internal => "internal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_field_value_uses_scalar_fields_and_falls_back_otherwise() {
        let arguments =
            r#"{"path":"src/main.rs","line":3,"ok":true,"paths":["a.rs","b.rs"],"nested":{"a":1}}"#;
        let shown = |field| key_field_value(arguments, Some(field)).map(|value| value.shown);
        assert_eq!(shown("path"), Some(r#""src/main.rs""#.to_owned()));
        assert_eq!(shown("line"), Some("3".to_owned()));
        assert_eq!(shown("ok"), Some("true".to_owned()));
        assert_eq!(shown("paths"), Some(r#""a.rs", "b.rs""#.to_owned()));
        assert_eq!(shown("missing"), None);
        assert_eq!(shown("nested"), None);
        assert_eq!(
            key_field_value(arguments, None).map(|value| value.shown),
            None
        );
        assert_eq!(
            key_field_value("not json", Some("path")).map(|value| value.shown),
            None
        );
        assert_eq!(
            key_field_value(r#"{"path":"x{"#, Some("path")).map(|value| value.shown),
            None
        );
        assert_eq!(
            key_field_value(r#"{"paths":[]}"#, Some("paths")).map(|value| value.shown),
            None
        );
        assert_eq!(
            key_field_value(r#"{"paths":["a.rs",{"b":1}]}"#, Some("paths"))
                .map(|value| value.shown),
            None
        );
    }

    #[test]
    fn key_field_value_keeps_the_raw_value_for_callers_that_need_it() {
        let arguments = r#"{"path":"src/main.rs","paths":["a.rs","b.rs"]}"#;
        assert_eq!(
            key_field_value(arguments, Some("path")).map(|value| value.text),
            Some("src/main.rs".to_owned())
        );
        assert_eq!(
            key_field_value(arguments, Some("paths")).map(|value| value.text),
            Some("a.rs, b.rs".to_owned())
        );
    }

    #[test]
    fn key_field_value_escapes_strings_before_quoting() {
        let arguments = r#"{"command":"say \"hi\"\n\tC:\\tmp"}"#;
        assert_eq!(
            key_field_value(arguments, Some("command")).map(|value| value.shown),
            Some(r#""say \"hi\"\n\tC:\\tmp""#.to_owned())
        );
    }

    #[test]
    fn rcip_rejections_have_localized_notices() {
        for code in ["rcip.unclosed", "rcip.malformed"] {
            assert_ne!(
                notice_text(code, &BTreeMap::new()),
                code,
                "{code} 缺本地化文案"
            );
        }
    }

    #[test]
    fn opencode_notices_keep_their_params() {
        let mut params = BTreeMap::new();
        params.insert("attempt".to_owned(), "2".to_owned());
        params.insert("message".to_owned(), "429 Too Many Requests".to_owned());
        let retry = notice_text("opencode.retry", &params);
        assert_ne!(retry, "opencode.retry");
        assert!(retry.contains('2'), "{retry}");
        assert!(!retry.contains("429"), "折叠行只放译文: {retry}");
        assert_eq!(
            notice_detail("opencode.retry", &params).as_deref(),
            Some("429 Too Many Requests")
        );
        assert!(notice_full("opencode.retry", &params).contains("429 Too Many Requests"));

        let mut skill = BTreeMap::new();
        skill.insert("name".to_owned(), "review".to_owned());
        assert!(notice_text("opencode.skill", &skill).contains("review"));

        let mut shell = BTreeMap::new();
        shell.insert("stage".to_owned(), "started".to_owned());
        assert_ne!(notice_text("opencode.shell", &shell), "opencode.shell");
        assert_eq!(notice_detail("opencode.shell", &shell), None);
        assert_eq!(
            notice_detail("opencode.retry", &BTreeMap::new()),
            None,
            "没有原文就不该有展开体"
        );
    }

    #[test]
    fn duration_suffix_keeps_the_adapter_number_and_marks_sub_second_spans() {
        assert_eq!(duration_suffix(None), "…");
        assert_eq!(duration_suffix(Some(0)), " <1s");
        assert_eq!(duration_suffix(Some(999)), " <1s");
        assert_eq!(duration_suffix(Some(1_000)), " 1s");
        assert_eq!(duration_suffix(Some(10_400)), " 10s");
        assert_eq!(format_duration(65_000), "1m 5s");
        assert_eq!(format_duration(3_720_000), "1h 2m");
    }

    #[test]
    fn compact_count_keeps_small_numbers_and_widens_units() {
        assert_eq!(compact_count(0), "0");
        assert_eq!(compact_count(999), "999");
        assert_eq!(compact_count(1_000), "1k");
        assert_eq!(compact_count(12_300), "12.3k");
        assert_eq!(compact_count(50_000), "50k");
        assert_eq!(compact_count(120_000), "120k");
        assert_eq!(compact_count(1_500_000), "1.5m");
    }

    #[test]
    fn compact_tokens_starts_at_ten_thousand_and_switches_to_m_at_ten_million() {
        assert_eq!(compact_tokens(9_999), "9999");
        assert_eq!(compact_tokens(10_000), "10k");
        assert_eq!(compact_tokens(10_301), "10.3k");
        assert_eq!(compact_tokens(105_917), "105.9k");
        assert_eq!(compact_tokens(10_000_000), "10M");
        assert_eq!(compact_tokens(12_500_000), "12.5M");
    }

    #[test]
    fn goal_progress_separates_rounds_from_budget() {
        assert_eq!(
            goal_progress(GoalProgress::Rounds {
                started: 3,
                max: Some(50)
            }),
            "r3/50"
        );
        assert_eq!(
            goal_progress(GoalProgress::Rounds {
                started: 7,
                max: None
            }),
            "r7",
            "不设上限就不画斜杠"
        );
        assert_eq!(
            goal_progress(GoalProgress::Budget {
                tokens_used: 12_300,
                token_budget: Some(50_000),
                time_used_s: None
            }),
            "12.3k/50k"
        );
        assert_eq!(
            goal_progress(GoalProgress::Budget {
                tokens_used: 12_300,
                token_budget: None,
                time_used_s: Some(252)
            }),
            "12.3k · 4m 12s"
        );
    }

    #[test]
    fn goal_summary_puts_the_reason_last_and_uses_the_label_override() {
        let goal = GoalState {
            id: "g-1".to_owned(),
            objective: "收掉契约".to_owned(),
            phase: GoalPhase::Paused,
            label: Some("卡住了".to_owned()),
            reason: Some("轮数到顶".to_owned()),
            progress: Some(GoalProgress::Rounds {
                started: 50,
                max: Some(50),
            }),
        };
        assert_eq!(
            goal_summary(Some(&goal)),
            "◎ goal 卡住了 · r50/50 · 收掉契约 · 轮数到顶"
        );
        assert_ne!(goal_summary(None), "goal.none", "没有目标也要有本地化文案");
    }
}
