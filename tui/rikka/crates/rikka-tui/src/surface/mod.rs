//! 弹出式窗口的共用原语：定位算术与外框，一处实现
//!
//! 九种弹出窗口只有两件事实是共享的：面板摆在哪个矩形、外框长什么样
//! `geometry` 只算矩形（纯函数，可表驱动测试），`shell` 只出节点
//! 键盘归属、滚轮归属、关闭条件都不在这里，各窗口自己声明

mod geometry;
mod shell;

pub use geometry::{Anchor, Extent, PANEL_CHROME, inner_width, place};
pub use shell::{
    FOOTER_ROWS, Footer, PanelShield, Shell, Title, decor, fit, frame, list_row, panel, push_line,
    selectable_row, shell, strip_break, text_row,
};
