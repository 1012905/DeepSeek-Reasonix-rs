//! The approvals a conversation remembers (Go: `session_grants.go`).
//!
//! A grant is an answer the person already gave, so the sidecar is its only
//! home: a session never saved has nothing to put them in, and the next save
//! carries them.

use std::fs;
use std::path::Path;

use super::branch::{BranchMetaError, load_branch_meta, update_branch_meta};

/// Most grants one sidecar hands back (Go: `MaxSessionGrants`).
pub const MAX_SESSION_GRANTS: usize = 256;

/// Longest single grant a sidecar hands back, in bytes.
pub const MAX_SESSION_GRANT_BYTES: usize = 512;

/// Returns the answers remembered for the conversation at `path`; a missing
/// or unreadable sidecar remembers nothing (Go: `LoadSessionGrants`).
pub fn load_session_grants(path: &Path) -> Vec<String> {
    if path.as_os_str().is_empty() {
        return Vec::new();
    }
    let meta = match load_branch_meta(path) {
        Ok(Some(meta)) => meta,
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for grant in meta.session_grants {
        if grant.is_empty()
            || grant.len() > MAX_SESSION_GRANT_BYTES
            || out.len() >= MAX_SESSION_GRANTS
        {
            continue;
        }
        out.push(grant);
    }
    out
}

/// Records the answers for the conversation at `path` without touching its
/// activity time (Go: `SaveSessionGrants`).
pub fn save_session_grants(path: &Path, grants: &[String]) -> Result<(), BranchMetaError> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    if fs::metadata(path).is_err() {
        return Ok(());
    }
    let mut grants = grants.to_vec();
    grants.sort();
    grants.truncate(MAX_SESSION_GRANTS);
    if load_session_grants(path) == grants {
        return Ok(());
    }
    update_branch_meta(path, false, |meta| {
        meta.session_grants = grants.clone();
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sessionstore::branch::{load_branch_meta, update_branch_meta};
    use crate::sessionstore::eventlog::test_support::tempdir;

    fn grants(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    #[test]
    fn an_absent_conversation_remembers_nothing() {
        let dir = tempdir();
        assert!(load_session_grants(Path::new("")).is_empty());
        assert!(load_session_grants(&dir.path().join("missing.jsonl")).is_empty());
    }

    #[test]
    fn saving_without_a_transcript_leaves_the_sidecar_alone() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = dir.path().join("never-saved.jsonl");
        save_session_grants(&path, &grants(&["read:*"]))?;
        assert!(load_branch_meta(&path)?.is_none());
        Ok(())
    }

    #[test]
    fn saved_grants_sort_and_survive_a_reload() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = dir.path().join("grants.jsonl");
        fs::write(
            &path, b"{}
",
        )
        .expect("write transcript");
        save_session_grants(&path, &grants(&["read:*", "bash:ls"]))?;
        let stored = load_session_grants(&path);
        assert_eq!(stored, grants(&["bash:ls", "read:*"]));
        let meta = load_branch_meta(&path)?.expect("sidecar");
        assert_eq!(meta.session_grants, stored);
        Ok(())
    }

    #[test]
    fn a_blank_or_oversized_grant_is_never_handed_back() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = dir.path().join("dirty.jsonl");
        fs::write(
            &path, b"{}
",
        )
        .expect("write transcript");
        let at_limit = "y".repeat(MAX_SESSION_GRANT_BYTES);
        update_branch_meta(&path, false, |meta| {
            meta.session_grants = vec![
                String::new(),
                "x".repeat(MAX_SESSION_GRANT_BYTES + 1),
                "kept".to_string(),
                at_limit.clone(),
            ];
            Ok(())
        })?;
        assert_eq!(
            load_session_grants(&path),
            grants(&["kept", at_limit.as_str()])
        );
        Ok(())
    }

    #[test]
    fn the_list_truncates_at_the_bound_it_claims() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = dir.path().join("many.jsonl");
        fs::write(&path, b"{}\n").expect("write transcript");
        let wide: Vec<String> = (0..(MAX_SESSION_GRANTS + 40))
            .map(|i| format!("grant-{i:04}"))
            .collect();
        save_session_grants(&path, &wide)?;
        let stored = load_session_grants(&path);
        assert_eq!(stored.len(), MAX_SESSION_GRANTS);
        assert_eq!(stored.first().map(String::as_str), Some("grant-0000"));
        assert_eq!(stored.last().map(String::as_str), Some("grant-0255"));
        Ok(())
    }

    #[test]
    fn writing_the_same_answers_again_costs_no_write() -> Result<(), BranchMetaError> {
        let dir = tempdir();
        let path = dir.path().join("stable.jsonl");
        fs::write(&path, b"{}\n").expect("write transcript");
        save_session_grants(&path, &grants(&["b", "a"]))?;
        let before = load_branch_meta(&path)?.expect("sidecar").revision;
        save_session_grants(&path, &grants(&["a", "b"]))?;
        let after = load_branch_meta(&path)?.expect("sidecar");
        assert_eq!(before, after.revision);
        assert_eq!(after.session_grants, grants(&["a", "b"]));
        Ok(())
    }
}
