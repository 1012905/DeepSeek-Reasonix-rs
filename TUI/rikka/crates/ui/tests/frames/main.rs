//! UI 黄金帧：对话、会话、启动页、设置、媒体与选择器的结构快照

mod attach;
mod branch;
mod chat;
mod columns;
mod compaction;
mod diff;
mod file_content;
mod file_picker;
mod files;
mod footer;
mod goal;
mod guide;
mod i18n;
mod input;
mod lifecycle;
#[cfg(feature = "media")]
mod media;
#[cfg(not(feature = "media"))]
mod media_off;
mod overlays;
mod pickers;
mod providers;
mod rcip;
mod request;
mod rewind;
mod screens;
mod sessions;
mod skill;
mod status;
mod support;
mod thinking;
mod trajectory;
mod transcript;
