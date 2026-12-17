//! 私有模块：只有重导出的 [`SecretSauce`] 出现在公开面。

/// 调味秘方。
#[derive(Debug, Default)]
pub struct SecretSauce {
    /// 辣度。
    pub heat: u8,
}

impl SecretSauce {
    /// 按辣度调一份。
    pub fn with_heat(heat: u8) -> Self {
        Self { heat }
    }
}
