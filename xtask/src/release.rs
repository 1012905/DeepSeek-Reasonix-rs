//! Release bookkeeping gate (audit B7).
//!
//! `cargo xtask release --check` keeps the three release identities in step:
//! the workspace package version in the root `Cargo.toml`, the Tauri shell
//! version in `gui/desktop-tauri/src-tauri/tauri.conf.json`, and the release notes
//! for that version under `release-notes/studio/`. This gate never tags a
//! release or creates a GitHub release; it only fails when the recorded
//! identities drift apart.

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::manifest::repo_root;

const CARGO_TOML: &str = "Cargo.toml";
const TAURI_CONF: &str = "gui/desktop-tauri/src-tauri/tauri.conf.json";
const NOTES_DIR: &str = "release-notes/studio";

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

    let Some(current) = parse_semver(cargo_version) else {
        violations.push(format!("workspace version {cargo_version} is not semver"));
        return violations;
    };
    for note in notes {
        let Some(note_ver) = parse_semver(note) else {
            continue;
        };
        if note_ver > current {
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
}
