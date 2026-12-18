//! 工具表：编译期注册，一个能力只声明一次
//!
//! 协议与前端只认识这里的名字、摘要、展示类型、用法与回灌策略。`kind` 是唯一的
//! 展示耦合点，具体渲染器在 UI 侧按它查；`feedback` 决定执行结果要不要回灌给
//! 模型。加能力不需要动协议
//!
//! 注册一个工具就自动获得 `get_<工具名>_guide_line` 的用法工具：名字由这里派生，
//! 内容就是 `guide`。所以 `guide` 必填——没有用法说明的能力不允许注册

use crate::RESERVED;
use crate::message::Status;

/// 工具执行结果是否回灌给模型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feedback {
    /// 每次调用都回灌
    Always,
    /// 成功时不回灌，失败时回灌错误——展示类工具的常态
    OnError,
    /// 成功失败都不回灌；失败只留在卡片上
    Never,
}

impl Feedback {
    /// `Always` 永远进信封，`OnError` 只在失败时进，`Never` 从不进
    pub fn should_send(self, status: Status) -> bool {
        match self {
            Self::Always => true,
            Self::OnError => matches!(status, Status::Error(_)),
            Self::Never => false,
        }
    }
}

/// 一个宿主能力的声明
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolSpec {
    /// 信封里的工具标记名，小写加下划线
    pub name: &'static str,
    /// 一行摘要，进 brief 的工具清单；单行非空，可以带末尾换行
    pub summary: &'static str,
    /// 展示类型，例如 `svg`；UI 认不得就只画文本
    pub kind: &'static str,
    /// 调用体的关键字段名：载荷是 JSON 对象时，UI 取该字段的值展示（字符串转义后加双引号）；缺省展示原文
    pub key_field: Option<&'static str>,
    /// 结构化用法说明，由派生的 guide_line 工具返回；不得为空
    pub guide: &'static str,
    /// 执行结果是否回灌给模型
    pub feedback: Feedback,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Registry {
    tools: &'static [ToolSpec],
}

impl Registry {
    /// 注册即校验：名字合法、唯一、不与信封撞名，摘要单行非空，且必须带用法说明
    pub fn new(tools: &'static [ToolSpec]) -> Self {
        for (index, tool) in tools.iter().enumerate() {
            assert!(
                is_tool_name(tool.name),
                "tool name `{}` must match [a-z][a-z0-9_]*",
                tool.name
            );
            assert!(
                !RESERVED.contains(&tool.name),
                "tool name `{}` collides with an envelope marker",
                tool.name
            );
            let summary = tool.summary.trim();
            assert!(
                !summary.is_empty(),
                "tool `{}` must provide a summary",
                tool.name
            );
            assert!(
                !summary.contains('\n'),
                "tool `{}` summary must be one line",
                tool.name
            );
            assert!(
                !tool.guide.trim().is_empty(),
                "tool `{}` must provide a guide",
                tool.name
            );
            if let Some(field) = tool.key_field {
                assert!(
                    !field.trim().is_empty(),
                    "tool `{}` key_field must not be empty",
                    tool.name
                );
            }
            for other in &tools[index + 1..] {
                assert!(
                    tool.name != other.name,
                    "tool `{}` is registered twice",
                    tool.name
                );
            }
            let guide = guide_name(tool.name);
            assert!(
                tools.iter().all(|other| other.name != guide),
                "tool `{guide}` collides with the guide tool of `{}`",
                tool.name
            );
        }
        Self { tools }
    }

    pub fn iter(&self) -> std::slice::Iter<'static, ToolSpec> {
        self.tools.iter()
    }

    /// 只按主工具名查；用法工具走 `primary_of_guide`
    pub fn get(&self, name: &str) -> Option<&'static ToolSpec> {
        self.tools.iter().find(|tool| tool.name == name)
    }

    /// 回灌策略只认主工具名。用法工具与未知工具都按 `Always` 处理：
    /// 前者必须把 guide 送到模型，后者要把 `unknown_tool` 送回去让它改正
    pub fn feedback_for(&self, name: &str) -> Feedback {
        self.get(name)
            .map_or(Feedback::Always, |tool| tool.feedback)
    }

    /// 用法工具名反查主工具：`get_<name>_guide_line`
    pub fn primary_of_guide(&self, name: &str) -> Option<&'static ToolSpec> {
        let primary = name.strip_prefix("get_")?.strip_suffix("_guide_line")?;
        self.get(primary)
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }
}

/// 注册时派生的用法工具名
pub fn guide_name(name: &str) -> String {
    format!("get_{name}_guide_line")
}

/// 工具名语法：小写字母开头，其余是小写字母、数字与下划线
pub(crate) fn is_tool_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('a'..='z'))
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// 一行的工具标记：返回（工具名，是否结束标记）。信封名字不算工具
pub(crate) fn marker_of(line: &str) -> Option<(&str, bool)> {
    let inner = line.strip_prefix("<｜")?.strip_suffix("｜>")?;
    let (name, end) = match inner.strip_suffix("_end") {
        Some(name) => (name, true),
        None => (inner.strip_suffix("_start")?, false),
    };
    (is_tool_name(name) && !RESERVED.contains(&name)).then_some((name, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOOLS: &[ToolSpec] = &[
        ToolSpec {
            name: "echo",
            summary: "原样返回",
            kind: "text",
            key_field: None,
            guide: "把 body 原样回显",
            feedback: Feedback::Always,
        },
        ToolSpec {
            name: "svg_viewer",
            summary: "渲染一张 SVG",
            kind: "svg",
            key_field: None,
            guide: "# 用法",
            feedback: Feedback::OnError,
        },
    ];

    #[test]
    fn lookup_finds_a_declared_tool() {
        let registry = Registry::new(TOOLS);
        assert_eq!(registry.get("echo").map(|tool| tool.kind), Some("text"));
        assert!(registry.get("missing").is_none());
    }

    #[test]
    fn feedback_decides_whether_a_result_is_sent() {
        assert!(Feedback::Always.should_send(Status::Ok));
        assert!(Feedback::Always.should_send(Status::Error("x")));
        assert!(!Feedback::OnError.should_send(Status::Ok));
        assert!(Feedback::OnError.should_send(Status::Error("x")));
        assert!(!Feedback::Never.should_send(Status::Ok));
        assert!(!Feedback::Never.should_send(Status::Error("x")));
    }

    #[test]
    fn feedback_lookup_only_uses_primary_tools() {
        let registry = Registry::new(TOOLS);
        assert_eq!(registry.feedback_for("echo"), Feedback::Always);
        assert_eq!(registry.feedback_for("svg_viewer"), Feedback::OnError);
        // guide 与未知工具都必须回结果，不能把主工具的静默策略套上去
        assert_eq!(
            registry.feedback_for("get_svg_viewer_guide_line"),
            Feedback::Always
        );
        assert_eq!(registry.feedback_for("missing"), Feedback::Always);
    }

    #[test]
    fn the_guide_tool_resolves_back_to_its_owner() {
        let registry = Registry::new(TOOLS);
        assert_eq!(
            registry
                .primary_of_guide("get_svg_viewer_guide_line")
                .map(|tool| tool.name),
            Some("svg_viewer")
        );
        assert!(
            registry
                .primary_of_guide("get_missing_guide_line")
                .is_none()
        );
        assert!(registry.primary_of_guide("svg_viewer").is_none());
    }

    #[test]
    fn marker_names_are_parsed_by_suffix() {
        assert_eq!(
            marker_of("<｜svg_viewer_start｜>"),
            Some(("svg_viewer", false))
        );
        assert_eq!(
            marker_of("<｜svg_viewer_end｜>"),
            Some(("svg_viewer", true))
        );
        assert_eq!(marker_of("<｜rcip_start｜>"), None);
        assert_eq!(marker_of("<｜Bad_start｜>"), None);
        assert_eq!(marker_of("tool: echo"), None);
    }

    #[test]
    #[should_panic(expected = "must provide a guide")]
    fn a_tool_without_a_guide_cannot_register() {
        const EMPTY: &[ToolSpec] = &[ToolSpec {
            name: "echo",
            summary: "原样返回",
            kind: "text",
            key_field: None,
            guide: " ",
            feedback: Feedback::Always,
        }];
        Registry::new(EMPTY);
    }

    #[test]
    #[should_panic(expected = "must provide a summary")]
    fn a_tool_without_a_summary_cannot_register() {
        const EMPTY: &[ToolSpec] = &[ToolSpec {
            name: "echo",
            summary: " \n",
            kind: "text",
            key_field: None,
            guide: "x",
            feedback: Feedback::Always,
        }];
        Registry::new(EMPTY);
    }

    #[test]
    #[should_panic(expected = "summary must be one line")]
    fn a_multi_line_summary_cannot_register() {
        const MULTI: &[ToolSpec] = &[ToolSpec {
            name: "echo",
            summary: "第一行\n第二行",
            kind: "text",
            key_field: None,
            guide: "x",
            feedback: Feedback::Always,
        }];
        Registry::new(MULTI);
    }

    #[test]
    #[should_panic(expected = "collides with an envelope")]
    fn a_tool_cannot_take_an_envelope_name() {
        const RESERVED_NAME: &[ToolSpec] = &[ToolSpec {
            name: "rcip",
            summary: "",
            kind: "text",
            key_field: None,
            guide: "x",
            feedback: Feedback::Always,
        }];
        Registry::new(RESERVED_NAME);
    }
}
