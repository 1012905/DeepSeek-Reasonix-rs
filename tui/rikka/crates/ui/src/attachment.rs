//! 草稿附件：剪贴板读进来的图片字节，与草稿里的 chip 一一对应
//!
//! chip 的显示文字就是普通文本，字节表只按 [`AttachmentId`] 找回字节。表项跟着
//! 引用走：草稿或撤销/重做/历史暂存里的原子还指向它，字节就留着，撤销能把 chip
//! 连同字节拿回来；引用都没了才释放

use std::sync::Arc;

/// 单张上限，与 `tui-terminal` 的读图上限一致；前端不做质量降采样
pub const MAX_ATTACHMENT_BYTES: usize = 8 * 1024 * 1024;
/// 一次草稿最多几张
pub const MAX_ATTACHMENTS: usize = 8;
/// 一次草稿的合计上限
pub const MAX_ATTACHMENT_TOTAL_BYTES: usize = 24 * 1024 * 1024;

/// 草稿内的附件编号：`#N` 就是它，同一份草稿里不复用
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct AttachmentId(u64);

impl AttachmentId {
    pub(crate) const fn new(number: u64) -> Self {
        Self(number)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

/// 一张待发送的图片
#[derive(Debug, Clone)]
pub struct Attachment {
    id: AttachmentId,
    mime: &'static str,
    bytes: Arc<Vec<u8>>,
}

impl Attachment {
    pub(crate) fn new(id: AttachmentId, mime: &'static str, bytes: Vec<u8>) -> Self {
        Self {
            id,
            mime,
            bytes: Arc::new(bytes),
        }
    }

    pub fn id(&self) -> AttachmentId {
        self.id
    }

    pub fn mime(&self) -> &'static str {
        self.mime
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// 字节的共享句柄：上传与回显共用同一份，不复制
    pub fn shared_bytes(&self) -> Arc<Vec<u8>> {
        Arc::clone(&self.bytes)
    }

    pub fn size(&self) -> usize {
        self.bytes.len()
    }
}

/// 拒绝插入的原因：文案由宿主翻
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachReject {
    /// 单张超过 [`MAX_ATTACHMENT_BYTES`]
    TooLarge,
    /// 草稿里的张数已满
    TooMany,
    /// 合计超过 [`MAX_ATTACHMENT_TOTAL_BYTES`]
    TooHeavy,
    /// 草稿放不下 chip 的显示文字
    NoRoom,
}

impl AttachReject {
    /// 给用户看的一句话
    pub fn message(self) -> String {
        match self {
            Self::TooLarge => crate::tf(
                "input.image_too_large",
                &[("limit", &mib(MAX_ATTACHMENT_BYTES))],
            ),
            Self::TooMany => crate::tf(
                "input.image_too_many",
                &[("limit", &MAX_ATTACHMENTS.to_string())],
            ),
            Self::TooHeavy => crate::tf(
                "input.image_too_heavy",
                &[("limit", &mib(MAX_ATTACHMENT_TOTAL_BYTES))],
            ),
            Self::NoRoom => crate::t("input.image_no_room").to_owned(),
        }
    }
}

pub(crate) fn mib(bytes: usize) -> String {
    (bytes / (1024 * 1024)).to_string()
}
