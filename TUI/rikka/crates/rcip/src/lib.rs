//! RikkaTUI Model Capability Injection Protocol：带内能力调用
//!
//! 模型把调用写进正文，前端解析出来执行；需要回灌时，结果作为普通用户消息送回模型。
//! 本 crate 只有协议本身：不认识任何具体工具，不做 IO，不碰终端

mod message;
mod parse;
mod result;
mod tool;

pub use message::{
    CallResult, ClassifiedPrompt, PromptKind, Status, brief, brief_selected, brief_with,
    brief_with_selected, classify_prompt, orch_event_message, result_message,
    result_with_events_message, time_context,
};
pub use parse::{Call, Piece, RejectReason, Stream};
pub use result::{ResultBlock, ResultStatus, parse_result_message};
pub use tool::{Feedback, Registry, ToolSpec, guide_name};

/// 调用信封。只有包在里面的内容才可能是调用
pub const START: &str = "<｜rcip_start｜>";
pub const END: &str = "<｜rcip_end｜>";

/// 结果信封。回灌时只装需要送回的结果
pub const RESULT_START: &str = "<｜rcip_result_start｜>";
pub const RESULT_END: &str = "<｜rcip_result_end｜>";

/// 说明信封。`/rikkatui` 注入的协议说明
pub const BRIEF_START: &str = "<｜rcip_brief_start｜>";
pub const BRIEF_END: &str = "<｜rcip_brief_end｜>";

/// 多智能体事件信封。宿主注入的会话状态变化，不是用户要求
pub const ORCH_START: &str = "<system-reminder source=\"rikkatui.orch\">";
pub const ORCH_END: &str = "</system-reminder>";

/// 信封与结果信封占用的名字：工具名不能是它们，否则标记会撞车
pub(crate) const RESERVED: &[&str] = &["rcip", "rcip_result"];

/// 工具开始的标记
pub fn tool_start(name: &str) -> String {
    format!("<｜{name}_start｜>")
}

/// 工具结束的标记
pub fn tool_end(name: &str) -> String {
    format!("<｜{name}_end｜>")
}
