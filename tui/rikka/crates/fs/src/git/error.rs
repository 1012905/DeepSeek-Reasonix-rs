//! 失败分类：git 缺失、不是仓库与普通失败要分开

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitError {
    NotRepo,
    Unavailable,
    Timeout,
    Failed(String),
}

pub(super) fn map_not_repo(error: GitError) -> GitError {
    match error {
        GitError::Failed(message) if message.contains(NOT_A_REPO) => GitError::NotRepo,
        other => other,
    }
}

/// 不是仓库时 git 的 stderr 会带这句；别的失败要留给调用方看
pub(super) const NOT_A_REPO: &str = "not a git repository";
