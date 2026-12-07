//! Build identity compiled into the bootstrap binary.
//!
//! The release lane must publish a bootstrap built from the tagged source, not
//! a stale artifact left over from an earlier build. The version rides
//! `CARGO_PKG_VERSION`; the commit is injected at release-build time through
//! `REASONIX_GIT_COMMIT` (CI sets it to the tagged SHA). `--build-info` prints
//! both so the release workflow can verify the shipped binary matches the tag
//! before it is signed and uploaded (C-07 guardrail).

/// Identity this binary was built with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildInfo {
    /// Semver from the package manifest; matches `tauri.conf.json` in a release.
    pub version: String,
    /// Git commit SHA injected at build time; empty for a bare source build.
    pub commit: String,
}

impl BuildInfo {
    /// Reads the identity from compile-time environment.
    pub fn from_build() -> Self {
        Self {
            version: option_env!("CARGO_PKG_VERSION")
                .unwrap_or("dev")
                .trim()
                .to_owned(),
            commit: option_env!("REASONIX_GIT_COMMIT")
                .unwrap_or("")
                .trim()
                .to_owned(),
        }
    }

    /// One-line `key=value` report the release guardrail parses back.
    pub fn render(&self) -> String {
        let commit = if self.commit.is_empty() {
            "unknown"
        } else {
            &self.commit
        };
        format!("version={} commit={commit}", self.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_carries_version_and_commit() {
        let info = BuildInfo {
            version: "1.0.1".to_owned(),
            commit: "c4bf7db67".to_owned(),
        };
        assert_eq!(info.render(), "version=1.0.1 commit=c4bf7db67");
    }

    #[test]
    fn an_uninjected_commit_reads_as_unknown() {
        let info = BuildInfo {
            version: "dev".to_owned(),
            commit: String::new(),
        };
        assert_eq!(info.render(), "version=dev commit=unknown");
    }
}
