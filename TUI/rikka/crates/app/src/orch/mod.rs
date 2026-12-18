//! 多智能体编排宿主：会话读写端口、效果执行、阻塞窗口、RCIP 编排工具与后台 git 通道

pub(crate) mod blocking;
pub(crate) mod catalog;
pub(crate) mod host;
pub(crate) mod notices;
pub(crate) mod tools;
#[allow(dead_code)]
pub(crate) mod worktree;
