//! 宿主能力：编译期注册的工具表与执行
//!
//! 工具只读宿主状态或排命令：展示与渲染由 ui 按 `kind` 去找。注册就是写代码，
//! 加一个能力等于加一条 `ToolSpec` 加一个分支；每个工具自动获得
//! `get_<名字>_guide_line` 的用法工具，内容就是它的 `guide`；`feedback` 决定
//! 执行结果要不要作为一条新提示词送回模型。编排工具把请求交给 `OrchHost`，
//! 补历史与分支读取都排给宿主已有的 worker

use tui_model::caps;
use tui_orch::OrchPolicy;
use tui_rcip::{CallResult, Registry, Status, ToolSpec};
use tui_shell::Shell;

use crate::orch::tools::ToolContext;

// 每个能力两份文案，都在 `prompts/<工具名>/` 下：`summary.md` 是一行摘要，进
// brief 的工具清单；`guide.md` 是长用法，由派生的 `get_<工具名>_guide_line` 返回。
// 摘要必须单行——文件末尾的换行由 `brief` 收掉

#[cfg(feature = "echo")]
const ECHO_SUMMARY: &str = include_str!("../../prompts/echo/summary.md");
#[cfg(feature = "echo")]
const ECHO_GUIDE: &str = include_str!("../../prompts/echo/guide.md");

/// SVG 画法：具体色值、不放外部引用；`currentColor` 由媒体层按主题注入
#[cfg(feature = "media")]
const SVG_SUMMARY: &str = include_str!("../../prompts/svg_viewer/summary.md");
#[cfg(feature = "media")]
const SVG_GUIDE: &str = include_str!("../../prompts/svg_viewer/guide.md");

const AGENT_LIST_SUMMARY: &str = include_str!("../../prompts/agent_list/summary.md");
const AGENT_LIST_GUIDE: &str = include_str!("../../prompts/agent_list/guide.md");
const AGENT_GET_SUMMARY: &str = include_str!("../../prompts/agent_get/summary.md");
const AGENT_GET_GUIDE: &str = include_str!("../../prompts/agent_get/guide.md");
const AGENT_VIEW_SUMMARY: &str = include_str!("../../prompts/agent_view/summary.md");
const AGENT_VIEW_GUIDE: &str = include_str!("../../prompts/agent_view/guide.md");
const AGENT_READ_SUMMARY: &str = include_str!("../../prompts/agent_read/summary.md");
const AGENT_READ_GUIDE: &str = include_str!("../../prompts/agent_read/guide.md");
const AGENT_CATALOG_SUMMARY: &str = include_str!("../../prompts/agent_catalog/summary.md");
const AGENT_CATALOG_GUIDE: &str = include_str!("../../prompts/agent_catalog/guide.md");
const AGENT_SPAWN_SUMMARY: &str = include_str!("../../prompts/agent_spawn/summary.md");
const AGENT_SPAWN_GUIDE: &str = include_str!("../../prompts/agent_spawn/guide.md");
const AGENT_SEND_SUMMARY: &str = include_str!("../../prompts/agent_send/summary.md");
const AGENT_SEND_GUIDE: &str = include_str!("../../prompts/agent_send/guide.md");
const AGENT_INTERRUPT_SUMMARY: &str = include_str!("../../prompts/agent_interrupt/summary.md");
const AGENT_INTERRUPT_GUIDE: &str = include_str!("../../prompts/agent_interrupt/guide.md");
const AGENT_RESPOND_SUMMARY: &str = include_str!("../../prompts/agent_respond/summary.md");
const AGENT_RESPOND_GUIDE: &str = include_str!("../../prompts/agent_respond/guide.md");
const AGENT_WATCH_SUMMARY: &str = include_str!("../../prompts/agent_watch/summary.md");
const AGENT_WATCH_GUIDE: &str = include_str!("../../prompts/agent_watch/guide.md");
const AGENT_UNWATCH_SUMMARY: &str = include_str!("../../prompts/agent_unwatch/summary.md");
const AGENT_UNWATCH_GUIDE: &str = include_str!("../../prompts/agent_unwatch/guide.md");

const TOOLS: &[ToolSpec] = &[
    // 回路测试工具，默认不注册：`--features echo` 才进表，brief 也只列已编译的工具
    #[cfg(feature = "echo")]
    ToolSpec {
        name: "echo",
        summary: ECHO_SUMMARY,
        kind: "text",
        key_field: None,
        guide: ECHO_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    #[cfg(feature = "media")]
    ToolSpec {
        name: "svg_viewer",
        summary: SVG_SUMMARY,
        kind: "svg",
        key_field: None,
        guide: SVG_GUIDE,
        // 成功时图已经在卡片里，不需要再走一轮；失败要让模型知道该改哪里
        feedback: tui_rcip::Feedback::OnError,
    },
    // 读工具：结果都要回灌，模型靠它判断下一步
    ToolSpec {
        name: "agent_list",
        summary: AGENT_LIST_SUMMARY,
        kind: "text",
        key_field: None,
        guide: AGENT_LIST_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_get",
        summary: AGENT_GET_SUMMARY,
        kind: "text",
        key_field: Some("session"),
        guide: AGENT_GET_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_view",
        summary: AGENT_VIEW_SUMMARY,
        kind: "text",
        key_field: Some("session"),
        guide: AGENT_VIEW_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_read",
        summary: AGENT_READ_SUMMARY,
        kind: "text",
        key_field: Some("session"),
        guide: AGENT_READ_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_catalog",
        summary: AGENT_CATALOG_SUMMARY,
        kind: "text",
        key_field: Some("session"),
        guide: AGENT_CATALOG_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    // 写工具：全部阻塞返回——结果没回来之前发起会话不会有别的注入；
    // spawn 的派遣收尾结果与期间事件合成一条一次交付
    ToolSpec {
        name: "agent_spawn",
        summary: AGENT_SPAWN_SUMMARY,
        kind: "text",
        key_field: Some("prompt"),
        guide: AGENT_SPAWN_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_send",
        summary: AGENT_SEND_SUMMARY,
        kind: "text",
        key_field: Some("session"),
        guide: AGENT_SEND_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_interrupt",
        summary: AGENT_INTERRUPT_SUMMARY,
        kind: "text",
        key_field: Some("session"),
        guide: AGENT_INTERRUPT_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_respond",
        summary: AGENT_RESPOND_SUMMARY,
        kind: "text",
        key_field: Some("session"),
        guide: AGENT_RESPOND_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_watch",
        summary: AGENT_WATCH_SUMMARY,
        kind: "text",
        key_field: Some("target"),
        guide: AGENT_WATCH_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
    ToolSpec {
        name: "agent_unwatch",
        summary: AGENT_UNWATCH_SUMMARY,
        kind: "text",
        key_field: Some("watch"),
        guide: AGENT_UNWATCH_GUIDE,
        feedback: tui_rcip::Feedback::Always,
    },
];

pub(crate) fn registry() -> Registry {
    Registry::new(TOOLS)
}

/// 当前能力与策略都允许的工具；guide 不受过滤，始终可解析
fn selected<'a>(
    shell: &'a Shell,
    policy: &'a OrchPolicy,
) -> impl Iterator<Item = &'static ToolSpec> + 'a {
    registry()
        .iter()
        .filter(move |tool| available(tool.name, shell, policy))
}

/// 工具是否进 brief 清单：能力决定接口是否存在，策略决定是否值得列
fn available(tool: &str, shell: &Shell, policy: &OrchPolicy) -> bool {
    match tool {
        // 派遣要能建会话、发首句；子代理上限为 0 时派遣没有意义
        "agent_spawn" => {
            policy.max_children > 0
                && [caps::SESSIONS_CREATE, caps::CHAT_STREAM, caps::PROMPT_SEND]
                    .iter()
                    .all(|capability| shell.state.has(capability))
        }
        "agent_send" => shell.state.has(caps::CHAT_STREAM) && shell.state.has(caps::PROMPT_SEND),
        "agent_interrupt" => shell.state.has(caps::SESSIONS_INTERRUPT),
        // 策略打开还不够：对应种类的交互能力必须存在，否则列出来也只会回 adapter_unsupported
        "agent_respond" => {
            (policy.respond_approvals && shell.state.has(caps::INTERACTION_APPROVALS))
                || (policy.respond_questions && shell.state.has(caps::INTERACTION_QUESTIONS))
        }
        _ => true,
    }
}

/// brief 清单里还有没有工具；自动注入只在有工具时发说明
pub(crate) fn has_tools(shell: &Shell, policy: &OrchPolicy) -> bool {
    selected(shell, policy).next().is_some()
}

/// `/rikkatui` 的说明：只列当前能力与策略允许的工具，随行要求照旧拼在末尾
pub(crate) fn brief_with(shell: &Shell, policy: &OrchPolicy, request: &str) -> String {
    tui_rcip::brief_with_selected(selected(shell, policy), request)
}

/// 这次执行结果要不要回灌。用法工具与未知工具由 `feedback_for` 兜底为 `Always`
pub(crate) fn should_feedback(tool: &str, result: &CallResult) -> bool {
    registry().feedback_for(tool).should_send(result.status)
}

/// 执行一次调用。用法工具由注册表派生，未知工具回错误码让模型自己改正
pub(crate) fn execute(tool: &str, body: &str, ctx: Option<&mut ToolContext<'_>>) -> CallResult {
    let registry = registry();
    if let Some(owner) = registry.primary_of_guide(tool) {
        return CallResult {
            tool: tool.to_owned(),
            status: Status::Ok,
            text: owner.guide.to_owned(),
        };
    }
    let Some(spec) = registry.get(tool) else {
        return failed(tool, "unknown_tool");
    };
    match spec.name {
        #[cfg(feature = "echo")]
        "echo" => CallResult {
            tool: tool.to_owned(),
            status: Status::Ok,
            text: body.to_owned(),
        },
        // 渲染在媒体线程里做；这里只做同一套廉价检查，让模型当场拿到失败码
        #[cfg(feature = "media")]
        "svg_viewer" => match tui_media::svg::check(body) {
            Ok(()) => CallResult {
                tool: tool.to_owned(),
                status: Status::Ok,
                text: String::new(),
            },
            Err(error) => CallResult {
                tool: tool.to_owned(),
                status: Status::Error(error.code),
                // 失败码之外把命中的写法也带上，模型才知道该删什么
                text: error.detail,
            },
        },
        "agent_list" | "agent_get" | "agent_view" | "agent_read" | "agent_catalog"
        | "agent_spawn" | "agent_send" | "agent_interrupt" | "agent_respond" | "agent_watch"
        | "agent_unwatch" => match ctx {
            Some(ctx) => crate::orch::tools::execute(spec.name, body, ctx),
            // 没有宿主状态只可能来自直接调用；生产路径总会带上
            None => failed(tool, "unavailable"),
        },
        _ => failed(tool, "not_implemented"),
    }
}

fn failed(tool: &str, code: &'static str) -> CallResult {
    CallResult {
        tool: tool.to_owned(),
        status: Status::Error(code),
        text: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use tui_model::{AdapterInfo, CapabilitySet};

    use super::*;

    fn shell(capabilities: &[&str]) -> Shell {
        let mut set = CapabilitySet::new();
        for capability in capabilities {
            set.insert(*capability);
        }
        Shell::new(
            AdapterInfo {
                id: "mock".to_owned(),
                name: "Mock".to_owned(),
                version: "0.1.0".to_owned(),
            },
            set,
        )
    }

    #[cfg(feature = "echo")]
    #[test]
    fn echo_returns_the_body_untouched() {
        let result = execute("echo", "第一行\n第二行", None);
        assert_eq!(result.status, Status::Ok);
        assert_eq!(result.text, "第一行\n第二行");
    }

    #[cfg(not(feature = "echo"))]
    #[test]
    fn echo_stays_out_of_the_table_without_its_feature() {
        assert!(registry().get("echo").is_none());
        assert_eq!(
            execute("echo", "hi", None).status,
            Status::Error("unknown_tool")
        );
        assert_eq!(
            execute("get_echo_guide_line", "", None).status,
            Status::Error("unknown_tool")
        );
    }

    #[test]
    fn an_unknown_tool_reports_a_code_instead_of_panicking() {
        assert_eq!(
            execute("nope", "", None).status,
            Status::Error("unknown_tool")
        );
        assert_eq!(
            execute("get_nope_guide_line", "", None).status,
            Status::Error("unknown_tool")
        );
    }

    #[test]
    fn every_tool_answers_its_generated_guide_tool() {
        for tool in registry().iter() {
            let name = tui_rcip::guide_name(tool.name);
            let result = execute(&name, "", None);
            assert_eq!(result.status, Status::Ok, "{name}");
            assert_eq!(result.text, tool.guide, "{name}");
        }
    }

    #[test]
    fn a_tool_without_host_state_reports_unavailable() {
        assert_eq!(
            execute("agent_list", "{}", None).status,
            Status::Error("unavailable")
        );
        assert_eq!(
            execute("agent_send", r#"{"session":"s-2","text":"hi"}"#, None).status,
            Status::Error("unavailable")
        );
    }

    #[test]
    fn the_brief_lists_registered_tools_and_their_guides() {
        let shell = shell(&[]);
        let text = brief_with(&shell, &OrchPolicy::default(), "");
        #[cfg(feature = "echo")]
        assert!(text.contains("- echo — "), "{text}");
        #[cfg(not(feature = "echo"))]
        assert!(!text.contains("echo"), "{text}");
        #[cfg(feature = "media")]
        {
            assert!(text.contains("- svg_viewer — "), "{text}");
            assert!(text.contains("get_svg_viewer_guide_line"), "{text}");
            assert!(text.contains("  返回值：仅失败时返回错误"), "{text}");
        }
        for name in [
            "agent_list",
            "agent_get",
            "agent_view",
            "agent_read",
            "agent_catalog",
        ] {
            assert!(text.contains(&format!("- {name} — ")), "{text}");
            assert!(text.contains(&format!("get_{name}_guide_line")), "{text}");
        }
        assert!(!text.contains("tool: "), "{text}");
    }

    #[test]
    fn write_tools_wait_for_their_capability_and_policy() {
        let bare = shell(&[]);
        let policy = OrchPolicy::default();
        assert!(!available("agent_spawn", &bare, &policy));
        assert!(!available("agent_send", &bare, &policy));
        assert!(!available("agent_interrupt", &bare, &policy));
        assert!(!available("agent_respond", &bare, &policy));

        // 策略打开但适配器没有对应交互能力：仍不进清单
        let approvals_policy = OrchPolicy {
            respond_approvals: true,
            ..OrchPolicy::default()
        };
        assert!(!available("agent_respond", &bare, &approvals_policy));
        let approvals = shell(&[caps::INTERACTION_APPROVALS]);
        assert!(available("agent_respond", &approvals, &approvals_policy));

        let questions_policy = OrchPolicy {
            respond_questions: true,
            ..OrchPolicy::default()
        };
        assert!(!available("agent_respond", &approvals, &questions_policy));
        let questions = shell(&[caps::INTERACTION_QUESTIONS]);
        assert!(available("agent_respond", &questions, &questions_policy));

        let writable = shell(&[
            caps::CHAT_STREAM,
            caps::PROMPT_SEND,
            caps::SESSIONS_CREATE,
            caps::SESSIONS_INTERRUPT,
        ]);
        assert!(available("agent_send", &writable, &policy));
        assert!(available("agent_interrupt", &writable, &policy));
        assert!(available("agent_spawn", &writable, &policy));

        let childless = OrchPolicy {
            max_children: 0,
            ..OrchPolicy::default()
        };
        assert!(!available("agent_spawn", &writable, &childless));
    }

    #[test]
    fn a_writable_adapter_lists_write_tools_but_not_a_disabled_respond() {
        let writable = shell(&[
            caps::CHAT_STREAM,
            caps::PROMPT_SEND,
            caps::SESSIONS_CREATE,
            caps::SESSIONS_INTERRUPT,
            caps::INTERACTION_APPROVALS,
        ]);
        let text = brief_with(&writable, &OrchPolicy::default(), "");
        for name in [
            "agent_spawn",
            "agent_send",
            "agent_interrupt",
            "agent_watch",
            "agent_unwatch",
        ] {
            assert!(text.contains(&format!("- {name} — ")), "{text}");
        }
        // 回应开关默认关闭：即便适配器支持审批也不进清单
        assert!(!text.contains("- agent_respond — "), "{text}");
        assert!(text.contains("get_agent_spawn_guide_line"), "{text}");

        let policy = OrchPolicy {
            respond_approvals: true,
            ..OrchPolicy::default()
        };
        let text = brief_with(&writable, &policy, "");
        assert!(text.contains("- agent_respond — "), "{text}");
    }

    #[test]
    fn every_write_tool_feeds_back_its_result() {
        let registry = registry();
        for name in [
            "agent_spawn",
            "agent_send",
            "agent_interrupt",
            "agent_respond",
            "agent_watch",
            "agent_unwatch",
        ] {
            let tool = registry.get(name).expect(name);
            assert_eq!(tool.feedback, tui_rcip::Feedback::Always, "{name}");
        }
    }

    #[cfg(feature = "media")]
    #[test]
    fn feedback_keeps_a_successful_svg_quiet_but_sends_its_error() {
        let ok = CallResult {
            tool: "svg_viewer".to_owned(),
            status: Status::Ok,
            text: String::new(),
        };
        assert!(!should_feedback("svg_viewer", &ok));

        let error = CallResult {
            tool: "svg_viewer".to_owned(),
            status: Status::Error("svg.rejected"),
            text: "image".to_owned(),
        };
        assert!(should_feedback("svg_viewer", &error));
    }

    #[cfg(feature = "echo")]
    #[test]
    fn echo_and_its_guide_always_feedback() {
        let echo = CallResult {
            tool: "echo".to_owned(),
            status: Status::Ok,
            text: "hi".to_owned(),
        };
        assert!(should_feedback("echo", &echo));

        let guide = CallResult {
            tool: "get_echo_guide_line".to_owned(),
            status: Status::Ok,
            text: "guide".to_owned(),
        };
        assert!(should_feedback("get_echo_guide_line", &guide));
    }

    #[cfg(feature = "media")]
    #[test]
    fn the_svg_guide_always_feedback() {
        let guide = CallResult {
            tool: "get_svg_viewer_guide_line".to_owned(),
            status: Status::Ok,
            text: "guide".to_owned(),
        };
        assert!(should_feedback("get_svg_viewer_guide_line", &guide));
    }

    #[test]
    fn unknown_tools_always_feedback() {
        let unknown = CallResult {
            tool: "nope".to_owned(),
            status: Status::Error("unknown_tool"),
            text: String::new(),
        };
        assert!(should_feedback("nope", &unknown));
    }

    #[cfg(feature = "media")]
    #[test]
    fn svg_viewer_accepts_a_plain_document_and_rejects_dangerous_ones() {
        let ok = execute(
            "svg_viewer",
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"##,
            None,
        );
        assert_eq!(ok.status, Status::Ok);
        assert!(ok.text.is_empty(), "渲染是宿主的事，结果不带正文");

        assert_eq!(
            execute("svg_viewer", "", None).status,
            Status::Error("svg.empty")
        );
        let rejected = execute("svg_viewer", r##"<svg><image href="x.png"/></svg>"##, None);
        assert_eq!(rejected.status, Status::Error("svg.rejected"));
        assert!(rejected.text.contains("image"), "{}", rejected.text);
    }
}
