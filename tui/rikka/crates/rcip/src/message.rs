//! 注入与回灌的消息生成
//!
//! 两条消息都是普通用户消息：brief 走 `/rikkatui`，结果走回合结束后的回灌。
//! 模板放在 `prompts/brief.md`，工具清单（含返回策略）是运行时填的

use crate::tool::{Feedback, Registry, ToolSpec, guide_name};
use crate::{BRIEF_END, BRIEF_START, ORCH_END, ORCH_START, RESULT_END, RESULT_START};
use crate::{tool_end, tool_start};

const TEMPLATE: &str = include_str!("../prompts/brief.md");
/// 说明信封的外壳：`brief.md` 自带这两行，回灌不带
const REMINDER_OPEN: &str = "<system reminder>";
const REMINDER_CLOSE: &str = "</system reminder>";
/// 时间上下文的两端：中间只放格式化好的本地时间
const TIME_OPEN: &str = "<system-reminder source=\"rikkatui\">The time is ";
const TIME_CLOSE: &str = " now.</system-reminder>";

/// 每条用户提示词前的时间上下文，独占一行
pub fn time_context(time: &str) -> String {
    format!("{TIME_OPEN}{time}{TIME_CLOSE}")
}

/// 多智能体事件：宿主注入的状态变化，整段是一封独立信封
pub fn orch_event_message(body: &str) -> String {
    let body = body.trim_end();
    if body.is_empty() {
        format!("{ORCH_START}\n{ORCH_END}")
    } else {
        format!("{ORCH_START}\n{body}\n{ORCH_END}")
    }
}

/// 一条提示词的归类结果
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClassifiedPrompt<'a> {
    /// 开头的时间上下文信封原文
    pub time: Option<&'a str>,
    pub kind: PromptKind<'a>,
}

/// 一条用户提示词的来源：用户自己写的，还是协议自己发的
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PromptKind<'a> {
    /// 用户自己写的：`text` 是去掉时间上下文后的正文
    Plain { text: &'a str },
    /// `/rikkatui` 的说明：`brief` 是信封原文，`request` 是随行的要求
    Brief { brief: &'a str, request: &'a str },
    /// 多智能体事件：`text` 是信封原文
    OrchEvent { text: &'a str },
    /// 宿主结果回灌
    Result,
    /// 阻塞交付：结果信封后跟着多智能体事件信封，合成一条提示词
    ResultWithEvents { result: &'a str, event: &'a str },
}

/// 认出一条提示词是谁发的，展示层据此决定怎么画
///
/// 只按整行认标记，且要求闭合：标记夹在正文里、或只有开头没有结尾，都算普通提示词。
/// 说明允许被 [`REMINDER_OPEN`] / [`REMINDER_CLOSE`] 包住，`brief.md` 就是这么写的；
/// 最前面的时间上下文独占一行，先剥掉再认其余内容
pub fn classify_prompt(text: &str) -> ClassifiedPrompt<'_> {
    let (time, body) = match split_time_context(text) {
        Some((time, body)) => (Some(time), body.trim_start()),
        None => (None, text),
    };
    ClassifiedPrompt {
        time,
        kind: classify_body(body),
    }
}

/// 剥开开头的时间上下文，返回（信封原文，剩余正文）；后面没有换行就不算注入
fn split_time_context(text: &str) -> Option<(&str, &str)> {
    let text = text.trim_start();
    let rest = text.strip_prefix(TIME_OPEN)?;
    let end = rest.find(TIME_CLOSE)?;
    let envelope_end = TIME_OPEN.len() + end + TIME_CLOSE.len();
    let body = text[envelope_end..].strip_prefix('\n')?;
    Some((&text[..envelope_end], body))
}

fn classify_body(body: &str) -> PromptKind<'_> {
    let text = body.trim();
    let rows: Vec<(usize, &str)> = line_offsets(text)
        .filter(|(_, line)| !line.trim().is_empty())
        .collect();
    let Some(&(first_at, first)) = rows.first() else {
        return PromptKind::Plain { text: body };
    };
    let first = first.trim();
    if first == RESULT_START {
        let Some(end) = rows.iter().position(|&(_, line)| line.trim() == RESULT_END) else {
            return PromptKind::Plain { text: body };
        };
        let (result_at, result_line) = rows[end];
        let result = text[first_at..result_at + result_line.len()].trim();
        let tail = end + 1;
        if tail == rows.len() {
            return PromptKind::Result;
        }
        // 结果信封后面还能接一段多智能体事件：阻塞交付把它们合成一条
        let Some(&(event_at, event_line)) = rows.get(tail) else {
            return PromptKind::Plain { text: body };
        };
        if event_line.trim() != ORCH_START {
            return PromptKind::Plain { text: body };
        }
        let Some(&(last_at, last_line)) = rows.last() else {
            return PromptKind::Plain { text: body };
        };
        if last_line.trim() != ORCH_END || last_at < event_at {
            return PromptKind::Plain { text: body };
        }
        return PromptKind::ResultWithEvents {
            result,
            event: text[event_at..last_at + last_line.len()].trim(),
        };
    }
    if first == ORCH_START {
        let Some(&(end_at, end_line)) = rows.last() else {
            return PromptKind::Plain { text: body };
        };
        if end_line.trim() != ORCH_END {
            return PromptKind::Plain { text: body };
        }
        return PromptKind::OrchEvent {
            text: text[first_at..end_at + end_line.len()].trim(),
        };
    }
    let start = if first == BRIEF_START {
        first_at
    } else if first == REMINDER_OPEN
        && rows
            .get(1)
            .is_some_and(|(_, line)| line.trim() == BRIEF_START)
    {
        rows[1].0
    } else {
        return PromptKind::Plain { text: body };
    };
    let Some(end) = rows
        .iter()
        .position(|&(at, line)| at >= start && line.trim() == BRIEF_END)
    else {
        return PromptKind::Plain { text: body };
    };
    let (end_at, end_line) = rows[end];
    let brief = text[start..end_at + end_line.len()].trim();
    // 要求写在信封之后；信封外面可能还压着一行收尾包裹
    let mut tail = end + 1;
    if rows
        .get(tail)
        .is_some_and(|(_, line)| line.trim() == REMINDER_CLOSE)
    {
        tail += 1;
    }
    let request = rows.get(tail).map_or("", |&(at, _)| text[at..].trim());
    PromptKind::Brief { brief, request }
}

/// 每行与它在 `text` 里的起始字节
fn line_offsets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut offset = 0;
    text.split('\n').map(move |line| {
        let at = offset;
        offset += line.len() + 1;
        (at, line)
    })
}

/// 一次宿主执行的结果；是否回灌给模型由 [`crate::ToolSpec::feedback`] 决定
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallResult {
    pub tool: String,
    pub status: Status,
    /// 结果正文，工具自己决定写什么
    pub text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// 失败码，例如 `unknown_tool`、`svg.rejected`
    Error(&'static str),
}

/// `/rikkatui` 注入的协议说明：信封标记、规则、当前工具清单
pub fn brief(registry: &Registry) -> String {
    brief_selected(registry.iter())
}

/// 只列选中的工具；调用方按能力与策略过滤后再渲染
pub fn brief_selected<'a>(tools: impl IntoIterator<Item = &'a ToolSpec>) -> String {
    let mut tools_text = String::new();
    for tool in tools {
        if !tools_text.is_empty() {
            tools_text.push('\n');
        }
        tools_text.push_str("- ");
        tools_text.push_str(tool.name);
        tools_text.push_str(" — ");
        // 摘要从文件读，末尾常带换行；清单是一行一项，收掉它
        tools_text.push_str(tool.summary.trim());
        tools_text.push('\n');
        tools_text.push_str("  用法工具：");
        tools_text.push_str(&guide_name(tool.name));
        match tool.feedback {
            Feedback::Always => {}
            Feedback::OnError => tools_text.push_str("\n  返回值：仅失败时返回错误"),
            Feedback::Never => {
                tools_text.push_str("\n  返回值：无（执行后不会再收到结果）");
            }
        }
    }
    let tools_text = if tools_text.is_empty() {
        "（无）".to_owned()
    } else {
        tools_text.trim_end().to_owned()
    };
    TEMPLATE
        .replace("{{tools}}", &tools_text)
        .trim_end()
        .to_owned()
}

/// `/rikkatui` 后面跟了自己的要求：说明与要求之间空一行，让两者各成一段
pub fn brief_with(registry: &Registry, request: &str) -> String {
    brief_with_selected(registry.iter(), request)
}

/// 选中工具的说明加上随行要求
pub fn brief_with_selected<'a>(
    tools: impl IntoIterator<Item = &'a ToolSpec>,
    request: &str,
) -> String {
    let brief = brief_selected(tools);
    let request = request.trim();
    if request.is_empty() {
        brief
    } else {
        format!("{brief}\n\n{request}")
    }
}

/// 阻塞交付：结果信封在前，事件信封在后，合成一条提示词
pub fn result_with_events_message(result: &str, events: &str) -> String {
    format!("{}\n\n{}", result.trim_end(), orch_event_message(events))
}

/// 回灌消息：传入的结果装在一个信封里，一个调用一个工具块，块内是 JSON。
/// 每块的 `id` 是前端给这次调用分配的条目 id，结果回来靠它对回卡片。
/// 调用方只传需要回灌的结果；静默调用的结果不进这里
pub fn result_message<'a>(blocks: impl IntoIterator<Item = (&'a str, &'a CallResult)>) -> String {
    let mut out = String::new();
    out.push_str(RESULT_START);
    out.push('\n');
    for (id, result) in blocks {
        out.push_str(&tool_start(&result.tool));
        out.push('\n');
        out.push_str(&result_json(id, result));
        out.push('\n');
        out.push_str(&tool_end(&result.tool));
        out.push('\n');
    }
    out.push_str(RESULT_END);
    out
}

/// 结果块的内容：`{"id":"…","status":"ok","text":"…"}`，失败多一个 `code`
fn result_json(id: &str, result: &CallResult) -> String {
    let mut out = String::from("{\"id\":\"");
    escape_json(id, &mut out);
    out.push_str("\",\"status\":\"");
    match result.status {
        Status::Ok => out.push_str("ok"),
        Status::Error(code) => {
            out.push_str("error");
            out.push_str("\",\"code\":\"");
            escape_json(code, &mut out);
        }
    }
    out.push_str("\",\"text\":\"");
    escape_json(result.text.trim_end(), &mut out);
    out.push_str("\"}");
    out
}

/// 手写转义：写入侧不引 serde 序列化；非 ASCII 字符原样留在 UTF-8 里
fn escape_json(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BRIEF_END, BRIEF_START, Feedback, RESULT_START, ToolSpec};

    const TOOLS: &[ToolSpec] = &[
        ToolSpec {
            name: "echo",
            summary: "原样返回 body",
            kind: "text",
            key_field: None,
            guide: "调用体原样回显",
            feedback: Feedback::Always,
        },
        ToolSpec {
            name: "svg_viewer",
            // 摘要从文件读，末尾带换行：清单仍要一行一项
            summary: "渲染一张 SVG\n",
            kind: "svg",
            key_field: None,
            guide: "# 画法",
            feedback: Feedback::OnError,
        },
    ];

    #[test]
    fn the_brief_marks_a_tool_that_never_returns() {
        const SILENT: &[ToolSpec] = &[ToolSpec {
            name: "quiet",
            summary: "只落卡片",
            kind: "text",
            key_field: None,
            guide: "调用体原样回显",
            feedback: Feedback::Never,
        }];
        let text = brief(&Registry::new(SILENT));
        assert!(
            text.contains("  返回值：无（执行后不会再收到结果）"),
            "{text}"
        );
    }

    #[test]
    fn an_empty_registry_says_so() {
        let text = brief(&Registry::default());
        assert!(text.contains("（无）"), "{text}");
    }

    #[test]
    fn a_request_follows_the_brief_as_its_own_paragraph() {
        let registry = Registry::new(TOOLS);
        let text = brief_with(&registry, "  画一个 TCP 握手图 ");
        assert!(text.ends_with("画一个 TCP 握手图"), "{text}");
        assert_eq!(text.matches(BRIEF_END).count(), 1, "{text}");
        assert!(
            text.contains("</system reminder>\n\n画一个 TCP 握手图"),
            "{text}"
        );
    }

    #[test]
    fn an_empty_request_leaves_the_brief_alone() {
        let registry = Registry::new(TOOLS);
        assert_eq!(brief_with(&registry, "   "), brief(&registry));
    }

    #[test]
    fn results_share_one_envelope_with_json_blocks() {
        let text = result_message([
            (
                "t-1:0",
                &CallResult {
                    tool: "echo".into(),
                    status: Status::Ok,
                    text: "hi".into(),
                },
            ),
            (
                "t-1:1",
                &CallResult {
                    tool: "svg_viewer".into(),
                    status: Status::Error("svg.rejected"),
                    text: "image".into(),
                },
            ),
        ]);
        assert_eq!(text.matches(RESULT_START).count(), 1);
        assert_eq!(text.matches(RESULT_END).count(), 1);
        assert!(text.contains(
            "<｜echo_start｜>\n{\"id\":\"t-1:0\",\"status\":\"ok\",\"text\":\"hi\"}\n<｜echo_end｜>"
        ));
        assert!(text.contains(
            "<｜svg_viewer_start｜>\n{\"id\":\"t-1:1\",\"status\":\"error\",\"code\":\"svg.rejected\",\"text\":\"image\"}\n<｜svg_viewer_end｜>"
        ));
        assert!(!text.contains("tool: "), "{text}");
        assert!(!text.ends_with('\n'));
    }

    #[test]
    fn json_escapes_quotes_and_newlines() {
        let text = result_message([(
            "t-1:0",
            &CallResult {
                tool: "echo".into(),
                status: Status::Ok,
                text: "a\"b\\c\nd".into(),
            },
        )]);
        assert!(text.contains(r#""text":"a\"b\\c\nd""#), "{text}");
    }

    #[test]
    fn the_brief_is_recognised_and_its_request_split_off() {
        let text = brief_with(&Registry::new(TOOLS), "画一张 TCP 握手图");
        let classified = classify_prompt(&text);
        assert!(classified.time.is_none());
        let PromptKind::Brief { brief, request } = classified.kind else {
            panic!("说明要被认出来: {text}");
        };
        assert!(brief.starts_with(BRIEF_START), "{brief}");
        assert!(brief.ends_with(BRIEF_END), "{brief}");
        assert!(!brief.contains("画一张"), "信封不含随行要求: {brief}");
        assert_eq!(request, "画一张 TCP 握手图");
    }

    #[test]
    fn a_bare_brief_has_an_empty_request() {
        let text = brief(&Registry::new(TOOLS));
        let classified = classify_prompt(&text);
        assert!(classified.time.is_none());
        let PromptKind::Brief { brief, request } = classified.kind else {
            panic!("说明要被认出来: {text}");
        };
        assert!(brief.ends_with(BRIEF_END));
        assert_eq!(request, "");
    }

    #[test]
    fn a_result_envelope_is_recognised() {
        let text = result_message([(
            "t-1:0",
            &CallResult {
                tool: "echo".into(),
                status: Status::Ok,
                text: "hi".into(),
            },
        )]);
        let classified = classify_prompt(&text);
        assert!(classified.time.is_none());
        assert_eq!(classified.kind, PromptKind::Result);
    }

    #[test]
    fn markers_outside_an_envelope_stay_plain() {
        for text in [
            // 标记与正文同一行不是信封
            format!("看这段：{BRIEF_START}"),
            // 只有开头没有闭合
            format!("{BRIEF_START}\n正文"),
            format!("{RESULT_START}\n<｜echo_start｜>\nhi\n<｜echo_end｜>"),
            "普通的一句话".to_owned(),
            String::new(),
        ] {
            let classified = classify_prompt(&text);
            assert!(classified.time.is_none(), "{text}");
            match classified.kind {
                PromptKind::Plain { text: body } => assert_eq!(body, text, "{text}"),
                other => panic!("{text} 不能认成 {other:?}"),
            }
        }
    }

    #[test]
    fn a_time_context_is_peeled_off_a_plain_prompt() {
        let time = time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
        let text = format!("{time}\n画个图");
        let classified = classify_prompt(&text);
        assert_eq!(classified.time, Some(time.as_str()));
        assert_eq!(classified.kind, PromptKind::Plain { text: "画个图" });
    }

    #[test]
    fn a_time_context_rides_before_a_brief() {
        let time = time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
        let text = format!("{time}\n{}", brief_with(&Registry::new(TOOLS), "画个图"));
        let classified = classify_prompt(&text);
        assert_eq!(classified.time, Some(time.as_str()));
        let PromptKind::Brief { brief, request } = classified.kind else {
            panic!("说明要被认出来: {text}");
        };
        assert!(brief.starts_with(BRIEF_START), "{brief}");
        assert_eq!(request, "画个图");
    }

    #[test]
    fn a_time_context_needs_its_own_line() {
        let time = time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
        let text = format!("{time}画个图");
        let classified = classify_prompt(&text);
        assert!(classified.time.is_none(), "{:?}", classified.time);
        assert_eq!(
            classified.kind,
            PromptKind::Plain {
                text: text.as_str()
            }
        );
    }

    #[test]
    fn an_orch_event_is_recognised_and_kept_whole() {
        let body = "多智能体事件（1 条）：\n- 子会话 s-2 回合 t-1 完成";
        let text = orch_event_message(body);
        let classified = classify_prompt(&text);
        assert_eq!(
            classified.kind,
            PromptKind::OrchEvent {
                text: text.as_str()
            }
        );
        assert!(text.starts_with(crate::ORCH_START), "{text}");
        assert!(text.ends_with(crate::ORCH_END), "{text}");
    }

    #[test]
    fn a_result_with_events_is_recognised_as_one_prompt() {
        let result = result_message([(
            "t-1:0",
            &CallResult {
                tool: "agent_spawn".to_owned(),
                status: Status::Ok,
                text: "{\"spawn\":0}".to_owned(),
            },
        )]);
        let event = orch_event_message("多智能体事件（1 条）：\n- 子会话 s-2 回合 t-1 完成");
        let text = result_with_events_message(
            &result,
            "多智能体事件（1 条）：\n- 子会话 s-2 回合 t-1 完成",
        );
        let classified = classify_prompt(&text);
        assert!(classified.time.is_none());
        let PromptKind::ResultWithEvents {
            result: got_result,
            event: got_event,
        } = classified.kind
        else {
            panic!("组合信封要被认出来: {text}");
        };
        assert_eq!(got_result, result);
        assert_eq!(got_event, event);
    }

    #[test]
    fn a_broken_orch_event_stays_plain() {
        for text in [
            format!("{}\n没有结尾", crate::ORCH_START),
            format!("{} 多智能体事件", crate::ORCH_START),
        ] {
            assert!(
                matches!(classify_prompt(&text).kind, PromptKind::Plain { .. }),
                "{text}"
            );
        }
    }

    #[test]
    fn a_time_context_rides_before_an_orch_event() {
        let time = time_context("2026-12-06T16:11:57+08:00[Asia/Shanghai]");
        let event = orch_event_message("事件");
        let text = format!("{time}\n{event}");
        let classified = classify_prompt(&text);
        assert_eq!(classified.time, Some(time.as_str()));
        assert_eq!(
            classified.kind,
            PromptKind::OrchEvent {
                text: event.as_str()
            }
        );
    }

    #[test]
    fn a_selected_brief_only_lists_the_chosen_tools() {
        let registry = Registry::new(TOOLS);
        let text = brief_selected(registry.iter().filter(|tool| tool.name == "echo"));
        assert!(text.contains("- echo — "), "{text}");
        assert!(!text.contains("svg_viewer"), "{text}");

        let text = brief_with_selected(
            registry.iter().filter(|tool| tool.name == "svg_viewer"),
            "画个图",
        );
        assert!(text.contains("- svg_viewer — "), "{text}");
        assert!(!text.contains("- echo — "), "{text}");
        assert!(text.ends_with("画个图"), "{text}");
    }
}
