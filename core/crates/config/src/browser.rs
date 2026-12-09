//! The `[browser]` section: the browser the agent drives (browser.go:12-17).
//!
//! Whether the tools exist at all is `[tools]` browser_tools, not this section.

use serde::Deserialize;

/// `[browser]`: the executable preference and the headless switch.
#[derive(Debug, Clone, PartialEq, Default, Deserialize)]
#[serde(default)]
pub struct BrowserSection {
    /// The 1.x shared-file switch, carried through a save as read.
    pub enabled: Option<bool>,
    /// When set, the only browser used; empty finds Chrome, Edge or Chromium.
    pub executable: String,
    /// True opens no window.
    pub headless: bool,
}

#[cfg(test)]
mod tests {
    use super::BrowserSection;

    #[test]
    fn defaults_are_absent_executable_and_not_headless() {
        // browser.go: SharedEnabled nil, Executable "", Headless false.
        let browser = BrowserSection::default();
        assert!(browser.enabled.is_none());
        assert_eq!(browser.executable, "");
        assert!(!browser.headless);
    }

    #[test]
    fn the_section_decodes_its_keys() {
        let browser: BrowserSection = toml::from_str(
            r#"
enabled = true
executable = "C:/Program Files/Google/Chrome/Application/chrome.exe"
headless = true
"#,
        )
        .expect("browser document decodes");
        assert_eq!(browser.enabled, Some(true));
        assert!(browser.executable.ends_with("chrome.exe"));
        assert!(browser.headless);
    }
}
