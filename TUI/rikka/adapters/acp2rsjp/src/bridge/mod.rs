//! 语义映射层：把 ACP 的消息形状变成 rikka 的内容、目录与事件载荷
//!
//! 这里只放纯函数与小状态机，不碰连接、seq 与回放；那些归 `adapter`

pub mod catalog;
pub mod commands;
pub mod content;
pub mod diff;
pub mod image;
pub mod plan;
pub mod request;
pub mod tool;
pub mod usage;
