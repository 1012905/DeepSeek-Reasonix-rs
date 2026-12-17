//! 文案的领域部分：语言本体在 `rikka_tui::i18n`
//!
//! 这一层只放认识会话状态、终端图形协议与前端错误的映射；资源文件随组件层走，
//! 键名仍是字符串

pub use rikka_tui::i18n::*;

use tui_model::SessionStatus;
use tui_render::ImageProtocol;

/// 思考等级的显示名：保留档 `default` 由前端本地化，其余档位名是模型自带的词，
/// 原样显示（`low`、`high`、`max`）
pub fn effort_label(effort: &str) -> &str {
    if effort == tui_model::DEFAULT_EFFORT {
        t("effort.default")
    } else {
        effort
    }
}

/// 权限档位的显示名：reasonix 的五档由前端本地化，其余适配器给的档位
/// 原样用 `label`（`fallback`）
pub fn permission_label<'a>(id: &str, fallback: &'a str) -> &'a str {
    match id {
        "readOnly" => t("permission.mode.read_only"),
        "ask" => t("permission.mode.ask"),
        "auto" => t("permission.mode.auto"),
        "dontAsk" => t("permission.mode.dont_ask"),
        "yolo" => t("permission.mode.yolo"),
        _ => fallback,
    }
}

pub const fn status_key(status: SessionStatus) -> &'static str {
    match status {
        SessionStatus::Idle => "status.idle",
        SessionStatus::Working => "status.working",
        SessionStatus::Waiting => "status.waiting",
        SessionStatus::Error => "status.error",
    }
}

/// 终端图形协议的显示名；设置屏在两种构建里都显示这一格
pub const fn protocol_key(protocol: ImageProtocol) -> &'static str {
    match protocol {
        ImageProtocol::None => "media.protocol.none",
        ImageProtocol::Halfblocks => "media.protocol.halfblocks",
        ImageProtocol::Sixel => "media.protocol.sixel",
    }
}

/// 前端自有错误：协议细节保留原文，外层句子本地化
pub fn shell_error(error: &tui_shell::ShellError) -> String {
    use tui_shell::ShellError as Error;
    match error {
        Error::CapabilityUnavailable(capability) => tf(
            "shell.error.capability_unavailable",
            &[("capability", capability)],
        ),
        Error::SwitchWhileRunning => t("shell.error.switch_while_running").to_owned(),
        Error::ReservedCommand(command) => {
            tf("shell.error.reserved_command", &[("command", command)])
        }
        Error::UnknownSession => t("shell.error.unknown_session").to_owned(),
        Error::UnknownRequest => t("shell.error.unknown_request").to_owned(),
        Error::RequestBusy => t("shell.error.request_busy").to_owned(),
        Error::ForkInFlight => t("shell.error.fork_in_flight").to_owned(),
        Error::RewindInFlight => t("shell.error.rewind_in_flight").to_owned(),
        Error::RewindWhileRunning => t("shell.error.rewind_while_running").to_owned(),
        Error::UnknownTurn => t("shell.error.unknown_turn").to_owned(),
        Error::RewindUnavailable => t("shell.error.rewind_unavailable").to_owned(),
        Error::InvalidRequestValue(error) => tf(
            "shell.error.request_rejected",
            &[("detail", &ui_value_error(error))],
        ),
        Error::ReplyMismatch => t("shell.error.reply_mismatch").to_owned(),
        Error::RcipRoundLimit => t("shell.error.rcip_round_limit").to_owned(),
        Error::Adapter(error) => tf("shell.error.adapter", &[("detail", &error.message)]),
    }
}

/// git 操作失败：领域错误码本地化，git 的 stderr 原文跟在后面
pub fn git_error(error: &tui_fs::git::GitError) -> String {
    use tui_fs::git::GitError as Error;
    match error {
        Error::NotRepo => t("git.not_repo").to_owned(),
        Error::Unavailable => t("files.git_unavailable").to_owned(),
        Error::Timeout => t("git.timeout").to_owned(),
        Error::Failed(detail) => tf("git.failed", &[("detail", detail)]),
    }
}

fn ui_value_error(error: &tui_model::UiValueError) -> String {
    use tui_model::UiValueError as Error;
    match error {
        Error::NotAnObject => t("error.value.not_object").to_owned(),
        Error::MissingField(field) => tf("error.value.missing_field", &[("field", field)]),
        Error::UnknownField(field) => tf("error.value.unknown_field", &[("field", field)]),
        Error::InvalidField(field) => tf("error.value.invalid_field", &[("field", field)]),
    }
}

#[cfg(all(test, feature = "media"))]
mod tests {
    use super::*;

    /// 媒体错误码的文案由媒体层新增，键必须同步进资源文件
    #[test]
    fn media_error_codes_have_locale_entries() {
        for code in tui_media::error_code::ALL {
            let key = format!("media.error.{code}");
            assert!(
                t_in_opt(Lang::ZhCn, &key).is_some(),
                "missing zh entry: {key}"
            );
            assert!(
                t_in_opt(Lang::EnUs, &key).is_some(),
                "missing en entry: {key}"
            );
        }
    }
}
