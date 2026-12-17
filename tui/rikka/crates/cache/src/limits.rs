//! 预算常量：按用途分，调容量只改这里

use crate::Class;

/// 会话 blob 的原始字节
pub const BLOB_BYTES: u64 = 16 << 20;
/// 解码后的源图
pub const SOURCE_BYTES: u64 = 48 << 20;
/// 按目标规格算出的成品
///
/// 成品分两段记账：UI 侧条目一条预算，解析侧的回退一条预算。两段在不同线程、
/// 各自的实例里计数，合起来才是这一类用途的上限
pub const ARTIFACT_BYTES: u64 = 48 << 20;
/// UI 侧成品条目
pub const ARTIFACT_ENTRY_BYTES: u64 = 36 << 20;
/// 解析侧的成品回退：UI 淘汰后再请求时省掉一次解码与缩放
///
/// 单条成品放不进普通表时，解析器仍保留最近一条，避免大图回退失效
pub const ARTIFACT_RESOLVED_BYTES: u64 = 12 << 20;
/// 终端编码载荷
pub const ENCODED_BYTES: u64 = 24 << 20;
/// 压缩溢出池：热层淘汰的成品留一份压缩副本，进程退出即丢失
pub const SPILL_BYTES: u64 = 64 << 20;

/// 该类用途的字节上限
pub const fn bytes(class: Class) -> u64 {
    match class {
        Class::Blob => BLOB_BYTES,
        Class::Source => SOURCE_BYTES,
        Class::Artifact => ARTIFACT_BYTES,
        Class::Encoded => ENCODED_BYTES,
    }
}

/// 该类用途的条目数上限：与字节上限一起参与淘汰
pub const fn items(class: Class) -> usize {
    match class {
        // 小图与缩略图都落在这层，条目多但单条小
        Class::Blob => 128,
        Class::Source => 48,
        Class::Artifact => 96,
        Class::Encoded => 96,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artifact_segments_add_up_to_the_class_budget() {
        assert_eq!(
            ARTIFACT_ENTRY_BYTES + ARTIFACT_RESOLVED_BYTES,
            ARTIFACT_BYTES
        );
        assert_eq!(bytes(Class::Artifact), ARTIFACT_BYTES);
    }
}
