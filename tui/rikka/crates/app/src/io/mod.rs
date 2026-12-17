//! 后台工作线程与外部进程：媒体、附件、git、编辑器与打开落点

#[cfg(feature = "media")]
pub(crate) mod blob;
pub(crate) mod branch;
pub(crate) mod clipboard;
pub(crate) mod editor;
pub(crate) mod git_snapshot;
#[cfg(feature = "media")]
pub(crate) mod media;
pub(crate) mod native_picker;
pub(crate) mod reveal;
pub(crate) mod upload;
