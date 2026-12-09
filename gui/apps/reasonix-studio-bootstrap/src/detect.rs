//! Installed-product detection and classification.
//!
//! The bootstrap only acts on products it owns. Rows that cannot be classified
//! are left alone; the upstream esengine original is removed only with an
//! explicit opt-in.

use std::path::{Path, PathBuf};

use crate::target::{
    LEGACY_PRODUCT_NAME, TARGET_INSTALL_DIR_NAME, TARGET_PRODUCT_NAME, UPSTREAM_UNINSTALL_EXE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductKind {
    /// Our 0.3.0 / 0.9.0 legacy line; removable by default.
    OursLegacy,
    /// The Rust target already installed.
    OursTarget,
    /// Upstream esengine original; untouched unless `--remove-upstream`.
    Upstream,
    /// Unrecognized Reasonix-adjacent row; left alone.
    Unknown,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RegRow {
    pub display_name: String,
    pub display_version: String,
    pub publisher: String,
    pub install_location: Option<PathBuf>,
    pub uninstall_string: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InstallEntry {
    pub kind: ProductKind,
    pub row: RegRow,
}

/// Classifies a registry row. The target name wins first; the bare legacy
/// name is ours. Upstream is marked by a version suffix in the display name or
/// the upstream Electron uninstaller filename. Publisher alone is not used:
/// our own legacy line shipped under the same esengine namespace.
pub fn classify(row: &RegRow) -> ProductKind {
    if row.display_name == TARGET_PRODUCT_NAME {
        return ProductKind::OursTarget;
    }
    if name_has_trailing_version(&row.display_name)
        || uninstaller_is_upstream(row.uninstall_string.as_deref())
    {
        return ProductKind::Upstream;
    }
    if row.display_name == LEGACY_PRODUCT_NAME {
        return ProductKind::OursLegacy;
    }
    ProductKind::Unknown
}

/// Upstream names carry the version after the product name, e.g.
/// `Reasonix Studio 2.59.0`; our legacy name has no trailing token.
fn name_has_trailing_version(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(LEGACY_PRODUCT_NAME) else {
        return false;
    };
    let rest = rest.trim_start();
    !rest.is_empty() && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// The last path segment, splitting on both separators so the classification of
/// a Windows `UninstallString` does not depend on the host the check runs on.
fn file_name_any_separator(program: &str) -> &str {
    program.rsplit(['\\', '/']).next().unwrap_or(program)
}

fn uninstaller_is_upstream(uninstall: Option<&str>) -> bool {
    let Some(uninstall) = uninstall else {
        return false;
    };
    let program = uninstall_program(uninstall);
    // Registry installers differ only in case, so compare case-insensitively.
    file_name_any_separator(&program).eq_ignore_ascii_case(UPSTREAM_UNINSTALL_EXE)
}

/// Splits an `UninstallString` into the launcher program and its existing
/// arguments. MSI strings keep the product code for `msiexec /x`.
pub fn uninstall_program(uninstall: &str) -> String {
    let trimmed = uninstall.trim();
    let Some(rest) = trimmed.strip_prefix('"') else {
        return trimmed
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_string();
    };
    match rest.split_once('"') {
        Some((program, _)) => program.to_string(),
        None => rest.to_string(),
    }
}

/// Whether the uninstaller delegates to Windows Installer (`msiexec /x …`).
pub fn is_msi_uninstall(uninstall: Option<&str>) -> bool {
    uninstall
        .map(|s| {
            let head = s.trim_start().to_ascii_lowercase();
            head == "msiexec" || head.starts_with("msiexec ")
        })
        .unwrap_or(false)
}

/// Registry rows sourced from the Uninstall keys.
pub trait RegistrySource {
    fn rows(&self) -> Vec<RegRow>;
}

/// Combines registry rows with a directory scan of `%LOCALAPPDATA%\Programs`.
/// Directory-only matches stay `Unknown`: without a registry row they cannot
/// be told apart from an upstream leftover, so the bootstrap never removes them.
pub fn scan(registry: &dyn RegistrySource, programs_dir: &Path) -> Vec<InstallEntry> {
    let mut entries: Vec<InstallEntry> = registry
        .rows()
        .into_iter()
        .filter(row_dir_exists)
        .map(|row| InstallEntry {
            kind: classify(&row),
            row,
        })
        .collect();

    for dir in programs_dir_entries(programs_dir) {
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let kind = if name == TARGET_INSTALL_DIR_NAME {
            ProductKind::OursTarget
        } else {
            ProductKind::Unknown
        };
        entries.push(InstallEntry {
            kind,
            row: RegRow {
                display_name: name.to_string(),
                install_location: Some(dir),
                ..Default::default()
            },
        });
    }
    entries
}

/// A registry row whose recorded install directory no longer exists is stale
/// residue from an uninstall: it must not be acted on, and it must not point a
/// later reinstall at a deleted custom path (C-05). Rows with no location are
/// kept; the uninstaller string is still their evidence.
fn row_dir_exists(row: &RegRow) -> bool {
    match &row.install_location {
        Some(location) => location.exists(),
        None => true,
    }
}

fn programs_dir_entries(programs_dir: &Path) -> Vec<PathBuf> {
    let Ok(iter) = std::fs::read_dir(programs_dir) else {
        return Vec::new();
    };
    iter.filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(LEGACY_PRODUCT_NAME))
        })
        .collect()
}

/// Whether `candidate` names a newer dotted version than `baseline`.
///
/// Segments are compared numerically, padded to the same length; a segment
/// that is not a number reads as zero. This guards against installing an older
/// installer over a newer target (B-05): a downgrade must be refused, not
/// silently allowed to overwrite the newer install.
pub fn version_is_newer(candidate: &str, baseline: &str) -> bool {
    let parse = |v: &str| -> Vec<u64> {
        v.trim()
            .trim_start_matches('v')
            .split('.')
            .map(|seg| {
                seg.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
                    .parse::<u64>()
                    .unwrap_or(0)
            })
            .collect()
    };
    let a = parse(candidate);
    let b = parse(baseline);
    let len = a.len().max(b.len());
    for i in 0..len {
        let av = a.get(i).copied().unwrap_or(0);
        let bv = b.get(i).copied().unwrap_or(0);
        if av != bv {
            return av > bv;
        }
    }
    false
}

/// Registry source used on Windows: reads the Uninstall keys through
/// `reg.exe`, the only registry accessor available without a new dependency.
#[cfg(windows)]
pub struct WindowsRegistry;

#[cfg(windows)]
impl RegistrySource for WindowsRegistry {
    fn rows(&self) -> Vec<RegRow> {
        const ROOTS: [&str; 3] = [
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKLM\Software\Microsoft\Windows\CurrentVersion\Uninstall",
            r"HKLM\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ];
        let mut rows = Vec::new();
        for root in ROOTS {
            let Ok(output) = std::process::Command::new("reg")
                .arg("query")
                .arg(root)
                .arg("/s")
                .output()
            else {
                continue;
            };
            let text = String::from_utf8_lossy(&output.stdout);
            let mut current: Option<RegRow> = None;
            for line in text.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("HKEY_") {
                    if let Some(row) = current.take()
                        && !row.display_name.is_empty()
                    {
                        rows.push(row);
                    }
                    current = Some(RegRow::default());
                } else if let Some(row) = current.as_mut() {
                    let mut parts = trimmed.split_whitespace();
                    let Some(name) = parts.next() else {
                        continue;
                    };
                    match name {
                        "DisplayName" => row.display_name = value_after_type(&mut parts),
                        "DisplayVersion" => row.display_version = value_after_type(&mut parts),
                        "Publisher" => row.publisher = value_after_type(&mut parts),
                        "InstallLocation" => {
                            let loc = value_after_type(&mut parts);
                            if !loc.is_empty() {
                                row.install_location = Some(PathBuf::from(loc));
                            }
                        }
                        "UninstallString" => {
                            let uninstall = value_after_type(&mut parts);
                            if !uninstall.is_empty() {
                                row.uninstall_string = Some(uninstall);
                            }
                        }
                        _ => {}
                    }
                }
            }
            if let Some(row) = current
                && !row.display_name.is_empty()
            {
                rows.push(row);
            }
        }
        rows
    }
}

#[cfg(windows)]
fn value_after_type(parts: &mut std::str::SplitWhitespace<'_>) -> String {
    parts.next(); // REG_SZ / REG_EXPAND_SZ / REG_DWORD type marker
    parts.collect::<Vec<_>>().join(" ")
}

/// Non-Windows stub: the bootstrap's migration target is Windows-only.
#[cfg(not(windows))]
pub struct WindowsRegistry;

#[cfg(not(windows))]
impl RegistrySource for WindowsRegistry {
    fn rows(&self) -> Vec<RegRow> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(name: &str, publisher: &str, uninstall: Option<&str>) -> RegRow {
        RegRow {
            display_name: name.to_string(),
            publisher: publisher.to_string(),
            uninstall_string: uninstall.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn target_name_is_the_rust_target() {
        assert_eq!(
            classify(&row(TARGET_PRODUCT_NAME, "esengine", None)),
            ProductKind::OursTarget
        );
    }

    #[test]
    fn exact_legacy_name_is_ours_even_with_esengine_publisher() {
        assert_eq!(
            classify(&row(LEGACY_PRODUCT_NAME, "esengine", None)),
            ProductKind::OursLegacy
        );
    }

    #[test]
    fn upstream_is_marked_by_version_suffix_or_uninstaller_name() {
        assert_eq!(
            classify(&row("Reasonix Studio 2.59.0", "", None)),
            ProductKind::Upstream
        );
        assert_eq!(
            classify(&row(
                "Reasonix Studio",
                "",
                Some(r#""C:\Apps\Uninstall Reasonix Studio.exe" /currentuser"#)
            )),
            ProductKind::Upstream
        );
    }

    #[test]
    fn publisher_alone_does_not_mark_upstream() {
        assert_eq!(
            classify(&row("Reasonix Studio", "esengine", None)),
            ProductKind::OursLegacy
        );
        assert_eq!(
            classify(&row("Something else", "esengine", None)),
            ProductKind::Unknown
        );
    }

    #[test]
    fn unknown_rows_are_left_alone() {
        assert_eq!(
            classify(&row("Unrelated App", "", None)),
            ProductKind::Unknown
        );
    }

    #[test]
    fn uninstall_string_splits_quoted_and_bare() {
        assert_eq!(
            uninstall_program(r#""C:\Program Files\app\uninstall.exe" /S"#),
            r"C:\Program Files\app\uninstall.exe"
        );
        assert_eq!(uninstall_program("msiexec /x {1234} /qn"), "msiexec");
    }

    #[test]
    fn upstream_uninstaller_name_is_matched_on_any_host() {
        for uninstall in [
            r#""C:\Program Files\Reasonix Studio\Uninstall Reasonix Studio.exe" /S"#,
            r#""C:/Apps/Uninstall Reasonix Studio.exe" /S"#,
            "\"/Applications/Reasonix Studio/uninstall reasonix studio.exe\" --quiet",
        ] {
            assert!(
                uninstaller_is_upstream(Some(uninstall)),
                "not classified as upstream: {uninstall}"
            );
        }
        assert!(!uninstaller_is_upstream(Some(
            r#""C:\Apps\uninstall.exe" /S"#
        )));
    }

    #[test]
    fn version_compare_is_numeric_and_pads_segments() {
        assert!(version_is_newer("1.0.1", "1.0.0"));
        assert!(version_is_newer("1.1", "1.0.9"));
        assert!(!version_is_newer("1.0.0", "1.0.1"));
        assert!(!version_is_newer("1.0.1", "1.0.1"));
        assert!(!version_is_newer("0.9.0", "1.0.0"));
        assert!(version_is_newer("v1.0.2", "1.0.1"));
    }

    #[test]
    fn msi_detection_follows_the_launcher_head() {
        assert!(is_msi_uninstall(Some("msiexec /x {1234} /qn")));
        assert!(!is_msi_uninstall(Some(r#""C:\app\uninstall.exe" /S"#)));
        assert!(!is_msi_uninstall(None));
    }

    struct FakeRegistry(Vec<RegRow>);
    impl RegistrySource for FakeRegistry {
        fn rows(&self) -> Vec<RegRow> {
            self.0.clone()
        }
    }

    #[test]
    fn a_row_pointing_at_a_deleted_directory_is_dropped() {
        let missing =
            std::env::temp_dir().join(format!("reasonix-bootstrap-missing-{}", std::process::id()));
        let existing = std::env::temp_dir().join(format!(
            "reasonix-bootstrap-existing-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&existing).expect("fixture dir");
        let rows = vec![
            RegRow {
                display_name: "Legacy Missing".into(),
                install_location: Some(missing.clone()),
                uninstall_string: Some("u".into()),
                ..Default::default()
            },
            RegRow {
                display_name: "Legacy Present".into(),
                install_location: Some(existing.clone()),
                uninstall_string: Some("u".into()),
                ..Default::default()
            },
            RegRow {
                display_name: "Legacy UninstallOnly".into(),
                install_location: None,
                uninstall_string: Some("u".into()),
                ..Default::default()
            },
        ];
        let temp = std::env::temp_dir();
        let names: Vec<String> = scan(&FakeRegistry(rows), &temp)
            .into_iter()
            .map(|entry| entry.row.display_name)
            .collect();
        assert!(!names.contains(&"Legacy Missing".to_string()));
        assert!(names.contains(&"Legacy Present".to_string()));
        assert!(names.contains(&"Legacy UninstallOnly".to_string()));
        let _ = std::fs::remove_dir_all(&existing);
    }
}
