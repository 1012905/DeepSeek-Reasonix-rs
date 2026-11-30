use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use super::paths::{safe_join, slug};
use super::read::load_memory_nofollow;
use super::{FactScope, Memory, Store, normalize_fact_scope};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FactStamp {
    pub path: PathBuf,
    pub digest: [u8; 32],
}

impl FactStamp {
    pub fn same_content(&self) -> bool {
        stamp_of_path(&self.path).is_some_and(|now| now.digest == self.digest)
    }
}

pub fn stamp_of_fact(store: &Store, fact: &Memory) -> (FactStamp, bool) {
    let name = slug(&fact.name);
    if name.is_empty() {
        return (FactStamp::default(), false);
    }
    let scope = normalize_fact_scope(fact.scope.unwrap_or(FactScope::Project).as_str());
    let Ok(path) = safe_join(&store.dir_for(scope), &format!("{name}.md")) else {
        return (FactStamp::default(), false);
    };
    match stamp_of_path(&path) {
        Some(stamp) => (stamp, true),
        None => (FactStamp::default(), false),
    }
}

pub fn stamp_of_path(path: &Path) -> Option<FactStamp> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let bytes = super::root::read_nofollow(path).ok()?;
    Some(FactStamp {
        path: path.to_path_buf(),
        digest: Sha256::digest(bytes).into(),
    })
}

pub fn fact_at(path: &Path) -> (Memory, bool) {
    if path.as_os_str().is_empty() {
        return (Memory::default(), false);
    }
    match load_memory_nofollow(path) {
        Ok(Some(memory)) => (memory, true),
        _ => (Memory::default(), false),
    }
}
