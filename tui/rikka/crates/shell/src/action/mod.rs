//! 前端自有动作、动作名解析与默认键位表
//!
//! 这些是产品策略：`tui-input` 只提供泛型的键位机制，不认识具体动作

mod keymap;
mod kind;
mod parse;

pub use keymap::default_keymap;
pub use kind::Action;
pub use parse::parse_action;

#[cfg(test)]
mod tests;
