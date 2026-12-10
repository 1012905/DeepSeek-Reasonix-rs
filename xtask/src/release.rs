//! Release bookkeeping gate (audit B7).
//!
//! `cargo xtask release --check` keeps the three release identities in step:
//! the workspace package version in the root `Cargo.toml`, the Tauri shell
//! version in `gui/desktop-tauri/src-tauri/tauri.conf.json`, and the release notes
//! for that version under `release-notes/studio/`. This gate never tags a
//! release or creates a GitHub release; it only fails when the recorded
//! identities drift apart.

use std::cmp::Ordering;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::manifest::repo_root;

const CARGO_TOML: &str = "Cargo.toml";
const TAURI_CONF: &str = "gui/desktop-tauri/src-tauri/tauri.conf.json";
const NOTES_DIR: &str = "release-notes/studio";

/// The renumbered releases: a note file under a retired `1.0.x` stem is that
/// release's note, renumbered to `1.0.0-alpha.N`. Drop this table when a real
/// `1.0.0` stable ships, or that release would read as `1.0.0-alpha.1`.
const RETIRED_NUMBERS: [(&str, &str); 4] = [
    ("1.0.0", "1.0.0-alpha.1"),
    ("1.0.1", "1.0.0-alpha.2"),
    ("1.0.2", "1.0.0-alpha.3"),
    ("1.0.3", "1.0.0-alpha.4"),
];

/// Parse a `major.minor.patch` version tuple; prerelease/build suffixes are
/// ignored for comparison.
fn parse_semver(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    Some((major, minor, patch))
}

fn canonical(version: &str) -> &str {
    let trimmed = version.strip_prefix('v').unwrap_or(version);
    RETIRED_NUMBERS
        .iter()
        .find(|(retired, _)| *retired == trimmed)
        .map_or(trimmed, |(_, alpha)| *alpha)
}

fn prerelease(version: &str) -> Option<&str> {
    let without_build = version.split('+').next().unwrap_or(version);
    without_build.split_once('-').map(|(_, pre)| pre)
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut left = a.split('.');
    let mut right = b.split('.');
    loop {
        match (left.next(), right.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(x), Ok(y)) => x.cmp(&y),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// Whether `note` sorts above `current` under semver precedence, with the
/// retired numbering read as its alpha twin. `None` when either side is not a
/// version, which the caller skips rather than treating as newer.
fn newer_than(note: &str, current: &str) -> Option<bool> {
    let note = canonical(note);
    let current = canonical(current);
    let core = parse_semver(note)?.cmp(&parse_semver(current)?);
    if core != Ordering::Equal {
        return Some(core == Ordering::Greater);
    }
    let order = match (prerelease(note), prerelease(current)) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(x), Some(y)) => compare_prerelease(x, y),
    };
    Some(order == Ordering::Greater)
}

/// Pure check: return one message per drifted identity. `notes` are the
/// `<semver>` stems of the release-note files present under `release-notes/studio`.
pub fn check(cargo_version: &str, tauri_version: &str, notes: &[String]) -> Vec<String> {
    let mut violations = Vec::new();

    if cargo_version != tauri_version {
        violations.push(format!(
            "workspace version {cargo_version} != tauri.conf.json version {tauri_version}"
        ));
    }

    let expected = format!("{cargo_version}.md");
    if !notes.iter().any(|note| note == cargo_version) {
        violations.push(format!("release-notes/studio/{expected} is missing"));
    }

    if parse_semver(cargo_version).is_none() {
        violations.push(format!("workspace version {cargo_version} is not semver"));
        return violations;
    }
    for note in notes {
        if newer_than(note, cargo_version) == Some(true) {
            violations.push(format!(
                "release notes {note}.md are newer than the workspace version {cargo_version}"
            ));
        }
    }
    violations
}

/// Pull the `"key": "value"` / `key = "value"` string out of one source line.
fn quoted_value(line: &str, key: &str) -> Option<String> {
    let idx = line.find(key)?;
    let after = &line[idx + key.len()..];
    let separator = after.find(['=', ':'])?;
    let rhs = &after[separator + 1..];
    let open = rhs.find('"')?;
    let rest = &rhs[open + 1..];
    let close = rest.find('"')?;
    Some(rest[..close].to_string())
}

fn workspace_version(cargo_toml: &str) -> Option<String> {
    let mut in_workspace_package = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_workspace_package = trimmed == "[workspace.package]";
            continue;
        }
        if in_workspace_package {
            return quoted_value(trimmed, "version");
        }
    }
    None
}

fn tauri_version(tauri_conf: &str) -> Option<String> {
    for line in tauri_conf.lines() {
        if let Some(value) = quoted_value(line.trim(), "\"version\"") {
            return Some(value);
        }
    }
    None
}

fn note_stems(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".md"))
        .map(|name| name.trim_end_matches(".md").to_string())
        .collect()
}

pub fn run(_args: &[String]) -> ExitCode {
    let root = repo_root();

    let cargo_toml = match fs::read_to_string(root.join(CARGO_TOML)) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("xtask release: cannot read {CARGO_TOML}: {err}");
            return ExitCode::FAILURE;
        }
    };
    let tauri_conf = match fs::read_to_string(root.join(TAURI_CONF)) {
        Ok(text) => text,
        Err(err) => {
            eprintln!("xtask release: cannot read {TAURI_CONF}: {err}");
            return ExitCode::FAILURE;
        }
    };

    let Some(cargo_version) = workspace_version(&cargo_toml) else {
        eprintln!("xtask release: no version under [workspace.package] in {CARGO_TOML}");
        return ExitCode::FAILURE;
    };
    let Some(tauri_version) = tauri_version(&tauri_conf) else {
        eprintln!("xtask release: no \"version\" in {TAURI_CONF}");
        return ExitCode::FAILURE;
    };
    let notes = note_stems(&root.join(NOTES_DIR));

    let violations = check(&cargo_version, &tauri_version, &notes);
    if !violations.is_empty() {
        for violation in &violations {
            eprintln!("xtask release: {violation}");
        }
        eprintln!(
            "xtask release: FAILED; align the workspace version, tauri.conf.json and release notes"
        );
        return ExitCode::FAILURE;
    }

    println!(
        "xtask release: OK (workspace {cargo_version}, tauri {tauri_version}, notes {NOTES_DIR}/{cargo_version}.md)"
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_identities_pass() {
        let notes = vec!["0.10.0".to_string(), "0.9.0".to_string()];
        assert!(check("0.10.0", "0.10.0", &notes).is_empty());
    }

    #[test]
    fn version_mismatch_fails() {
        let notes = vec!["0.10.0".to_string()];
        let violations = check("0.10.0", "1.0.0", &notes);
        assert_eq!(violations.len(), 1);
    }

    #[test]
    fn missing_notes_fails() {
        let violations = check("1.0.0", "1.0.0", &["0.10.0".to_string()]);
        assert!(violations.iter().any(|v| v.contains("1.0.0.md is missing")));
    }

    #[test]
    fn newer_notes_fails() {
        let violations = check("0.10.0", "0.10.0", &["1.0.0".to_string()]);
        assert!(violations.iter().any(|v| v.contains("1.0.0.md are newer")));
    }

    #[test]
    fn semver_parse_handles_prerelease() {
        assert_eq!(parse_semver("1.0.0-rc.1"), Some((1, 0, 0)));
        assert!(parse_semver("not-a-version").is_none());
    }

    #[test]
    fn a_prerelease_stem_orders_by_semver() {
        assert_eq!(newer_than("1.0.0-alpha.10", "1.0.0-alpha.9"), Some(true));
        assert_eq!(newer_than("1.0.0-alpha.4", "1.0.0-alpha.4.1"), Some(false));
        assert_eq!(newer_than("2.0.0", "2.0.0-rc.1"), Some(true));
        assert_eq!(newer_than("1.0.0-alpha.4", "1.0.0-alpha.4"), Some(false));
        assert_eq!(newer_than("not-a-version", "1.0.0"), None);
    }

    #[test]
    fn a_retired_note_stem_reads_as_its_alpha_twin() {
        assert_eq!(newer_than("1.0.3", "1.0.0-alpha.4"), Some(false));
        assert_eq!(newer_than("1.0.3", "1.0.0-alpha.5"), Some(false));
        assert_eq!(newer_than("1.0.3", "1.0.0-alpha.3"), Some(true));
    }

    #[test]
    fn the_renumbered_line_passes_its_own_gate() {
        let notes = ["1.0.0", "1.0.1", "1.0.2", "1.0.3", "1.0.0-alpha.4"].map(String::from);
        assert!(check("1.0.0-alpha.4", "1.0.0-alpha.4", &notes).is_empty());
    }
}
