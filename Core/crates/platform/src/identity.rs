//! The process's real uid, when the OS exposes one.

/// The process's real uid; `None` where the OS exposes no uid through the
/// filesystem layer (Windows ownership is decided by the caller).
pub fn current_uid() -> Option<u32> {
    #[cfg(unix)]
    {
        Some(rustix::process::getuid().as_raw())
    }
    #[cfg(not(unix))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_the_test_owns_carries_the_process_uid() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let dir = crate::test_support::tempdir();
            let meta = std::fs::metadata(dir.path()).unwrap();
            assert_eq!(current_uid(), Some(meta.uid()));
        }
        #[cfg(not(unix))]
        {
            assert_eq!(current_uid(), None);
        }
    }
}
