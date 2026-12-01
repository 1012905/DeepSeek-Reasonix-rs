//! Remote-cache detection for the projections.
//!
//! `path_looks_remote` answers from the spelling, which is exact on every
//! platform. `filesystem_remote` needs the mount's filesystem type; the mount
//! table is reached through `statfs`, which this crate may not call (it forbids
//! unsafe code), so the declaration stays false and the path spelling carries
//! the decision (docs/contracts/state.md §6).

use std::path::Path;

pub fn path_looks_remote(path: &str) -> bool {
    let clean = path.replace('\\', "/");
    if clean.starts_with("//") {
        return true;
    }
    ["/net/", "/nfs/", "/afs/"]
        .iter()
        .any(|prefix| clean.starts_with(prefix))
}

pub fn filesystem_remote(_path: &Path) -> bool {
    false
}
