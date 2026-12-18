//! rikka-tui：rikkatui 的组件层
//!
//! 只依赖 `tui-core` / `tui-render` / `tui-input`：主题语义色、文本工具、
//! 按钮与输入位、列表条目、编辑器、列表游标与搜索词、通知、提示浮层、
//! 面板外壳、正文行、i18n、markdown 与代码分词。不认识会话、回合、工具
//! 调用这些领域概念；屏、卡片与浮层在 `tui-ui`

pub mod button;
pub mod chip;
pub mod editor;
pub mod entry;
pub mod field;
pub mod highlight;
pub mod i18n;
pub mod list;
pub mod markdown;
pub mod node;
pub mod notification;
pub mod row;
pub mod search;
pub mod section;
pub mod select;
pub mod spinner;
pub mod surface;
pub mod text;
pub mod theme;
pub mod tips;
pub mod tooltip;
pub mod tree;

pub use i18n::{Lang, current, fill, set_language, t, t_in, t_in_opt, tf};
pub use theme::{Theme, ThemeChoice, ThemeFile, parse_theme_file};
