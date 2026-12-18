//! 调用卡共用的一行标题：状态点 + 工具名 + 参数摘要
//!
//! 适配器工具与宿主调用共用一个语法：`● name(args)`。`args` 是压平后的参数摘要，
//! 按剩余列宽截断并包进括号；摘要来自工具声明的关键字段，命中不了就用载荷原文。
//! 摘要放不下或载荷还有后续行时，展开态把原文补在正文位置。括号、截断与缩进都在
//! 这里定，两个卡面只负责给名字、摘要与状态点颜色

use rikka_tui::text::{truncate, width};

/// 标题前的状态点：颜色由各自的 status 决定
pub(super) const CALL_DOT: &str = "●";
/// 结果行前缀：把输出和调用分开
pub(super) const CALL_RESULT_GLYPH: &str = "└";
/// 折叠预览里 `└ ` 占的列数
pub(super) const CALL_RESULT_PREFIX_COLUMNS: u16 = 2;
pub(super) const CALL_HEADER_INDENT: u16 = 2;
/// 正文缩到工具名下面：标题的 `● ` 正好两列
pub(super) const CALL_BODY_INDENT: u16 = 4;

/// 参数摘要：压平成一行、按剩余列宽截断，包进括号；空载荷或 `{}` 不展示。
/// 第二个返回值表示摘要有没有被截掉，展开态据此补原文
pub(super) fn header_arguments(name: &str, text: &str, budget: u16) -> (Option<String>, bool) {
    let text = text.trim();
    if text.is_empty() || text == "{}" {
        return (None, false);
    }
    let flat = text.replace(['\n', '\r'], " ");
    let room = budget.saturating_sub(width(CALL_DOT) + 1 + width(name) + 2);
    if room == 0 {
        return (None, true);
    }
    let clipped = width(&flat) > room;
    (Some(format!("({})", truncate(&flat, room))), clipped)
}
