//! The `[tools.background_jobs]` section: parent-created background job tuning
//! (background_jobs_config.go:4-6).

use serde::Deserialize;

/// `[tools.background_jobs]`: the stalled-job warning threshold.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct BackgroundJobsSection {
    /// Omitted/negative keeps the built-in default; explicit 0 disables the
    /// notice.
    pub stalled_warning_seconds: Option<i64>,
}

#[cfg(test)]
mod tests {
    use super::BackgroundJobsSection;

    #[test]
    fn default_is_unset() {
        let jobs = BackgroundJobsSection::default();
        assert!(jobs.stalled_warning_seconds.is_none());
    }

    #[test]
    fn the_threshold_decodes() {
        let jobs: BackgroundJobsSection = toml::from_str("stalled_warning_seconds = 1200\n")
            .expect("background_jobs document decodes");
        assert_eq!(jobs.stalled_warning_seconds, Some(1200));
    }
}
