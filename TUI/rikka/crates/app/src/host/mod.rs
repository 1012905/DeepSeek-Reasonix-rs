//! 本机环境与宿主能力：时钟、系统信息、通知、stderr 兜底与 RCIP 工具表

pub(crate) mod clock;
pub(crate) mod notifications;
pub(crate) mod rcip;
pub(crate) mod stderr;
pub(crate) mod system;
