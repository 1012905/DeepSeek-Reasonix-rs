//! 缓存词汇：释放边界（`Scope`）与用途（`Class`）

use std::fmt;
use std::sync::Arc;

/// 会话的稳定标识
///
/// 缓存层不认识产品模型，只按字符串归属；调用方从会话 id 转换而来
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionKey(Arc<str>);

impl SessionKey {
    pub fn new(value: impl Into<Arc<str>>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for SessionKey {
    fn from(value: &str) -> Self {
        Self::new(value)
    }
}

impl From<String> for SessionKey {
    fn from(value: String) -> Self {
        Self::new(value)
    }
}

impl From<Arc<str>> for SessionKey {
    fn from(value: Arc<str>) -> Self {
        Self::new(value)
    }
}

impl fmt::Display for SessionKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

/// 释放边界：同一个 `Scope` 下的条目一起失效
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// 进程级常驻：内置资产、图标、头像
    Global,
    /// 一个会话产生的全部派生数据
    Session(SessionKey),
}

impl Scope {
    /// 会话边界：调用方从自己的会话标识转换，缓存层不认识产品类型
    pub fn session(id: &str) -> Self {
        Self::Session(SessionKey::new(id))
    }
}

/// 用途：预算与统计的单位
///
/// 与来源无关，只看这份数据在链路里的位置；同一张图在四类里各占一份
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Class {
    /// 会话 blob 的原始字节
    Blob,
    /// 解码后的源图，跨规格复用
    Source,
    /// 按目标规格算出的成品
    Artifact,
    /// 终端编码载荷
    Encoded,
}
