//! Release bookkeeping gate (audit B7).
//!
//! `cargo xtask release --check` keeps the release identities in step: the
//! workspace package version in the root `Cargo.toml`, the versions carried by
//! the Tauri shell (`tauri.conf.json`, its `Cargo.toml`, its `package.json`),
//! and the release notes for that version under `release-notes/studio/`. This
//! gate never tags a release or creates a GitHub release; it only fails when
//! the recorded identities drift apart.

use std::cmp::Ordering;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::manifest::repo_root;

const CARGO_TOML: &str = "Cargo.toml";
const TAURI_CONF: &str = "gui/desktop-tauri/src-tauri/tauri.conf.json";
const SHELL_CARGO_TOML: &str = "gui/desktop-tauri/src-tauri/Cargo.toml";
const SHELL_PACKAGE_JSON: &str = "gui/desktop-tauri/package.json";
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

/// Pure check: return one message per drifted identity. `mirrors` are the other
/// release identities, labelled by the file that carries them; `notes` are the
/// `<semver>` stems of the release-note files present under `release-notes/studio`.
pub fn check(cargo_version: &str, mirrors: &[(&str, &str)], notes: &[String]) -> Vec<String> {
    let mut violations = Vec::new();

    for (file, version) in mirrors {
        if *version != cargo_version {
            violations.push(format!(
                "workspace version {cargo_version} != {file} version {version}"
            ));
        }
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

/// Pull the `key = "value"` / `"key": "value"` string out of one source line.
/// The key anchors at the line start so `rust-version` cannot answer for `version`.
fn quoted_value(line: &str, key: &str) -> Option<String> {
    let after = line.strip_prefix(key)?;
    let separator = after.find(['=', ':'])?;
    let rhs = &after[separator + 1..];
    let open = rhs.find('"')?;
    let rest = &rhs[open + 1..];
    let close = rest.find('"')?;
    Some(rest[..close].to_string())
}

/// The `version` assigned inside one manifest table, up to the next table header.
fn table_version(manifest: &str, table: &str) -> Option<String> {
    let mut in_table = false;
    for line in manifest.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_table = trimmed == table;
            continue;
        }
        if in_table && let Some(value) = quoted_value(trimmed, "version") {
            return Some(value);
        }
    }
    None
}

fn json_version(json: &str) -> Option<String> {
    for line in json.lines() {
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

fn read_at(root: &Path, rel: &str) -> Option<String> {
    match fs::read_to_string(root.join(rel)) {
        Ok(text) => Some(text),
        Err(err) => {
            eprintln!("xtask release: cannot read {rel}: {err}");
            None
        }
    }
}

pub fn run(_args: &[String]) -> ExitCode {
    let root = repo_root();

    let (Some(cargo_toml), Some(tauri_conf), Some(shell_toml), Some(shell_json)) = (
        read_at(&root, CARGO_TOML),
        read_at(&root, TAURI_CONF),
        read_at(&root, SHELL_CARGO_TOML),
        read_at(&root, SHELL_PACKAGE_JSON),
    ) else {
        return ExitCode::FAILURE;
    };

    let Some(cargo_version) = table_version(&cargo_toml, "[workspace.package]") else {
        eprintln!("xtask release: no version under [workspace.package] in {CARGO_TOML}");
        return ExitCode::FAILURE;
    };
    let shell = [
        (TAURI_CONF, json_version(&tauri_conf)),
        (SHELL_CARGO_TOML, table_version(&shell_toml, "[package]")),
        (SHELL_PACKAGE_JSON, json_version(&shell_json)),
    ];
    let mut mirrors = Vec::new();
    for (file, version) in &shell {
        let Some(version) = version else {
            eprintln!("xtask release: no \"version\" in {file}");
            return ExitCode::FAILURE;
        };
        mirrors.push((*file, version.as_str()));
    }
    let notes = note_stems(&root.join(NOTES_DIR));

    let violations = check(&cargo_version, &mirrors, &notes);
    if !violations.is_empty() {
        for violation in &violations {
            eprintln!("xtask release: {violation}");
        }
        eprintln!(
            "xtask release: FAILED; align the workspace version, the Tauri shell identities and the release notes"
        );
        return ExitCode::FAILURE;
    }

    println!(
        "xtask release: OK (workspace {cargo_version}, shell mirrors agree, notes {NOTES_DIR}/{cargo_version}.md)"
    );
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mirrors<'a>(versions: &[&'a str]) -> Vec<(&'static str, &'a str)> {
        [TAURI_CONF, SHELL_CARGO_TOML, SHELL_PACKAGE_JSON]
            .iter()
            .zip(versions)
            .map(|(file, version)| (*file, *version))
            .collect()
    }

    #[test]
    fn matching_identities_pass() {
        let notes = vec!["0.10.0".to_string(), "0.9.0".to_string()];
        assert!(check("0.10.0", &mirrors(&["0.10.0", "0.10.0", "0.10.0"]), &notes).is_empty());
    }

    #[test]
    fn version_mismatch_fails() {
        let notes = vec!["0.10.0".to_string()];
        let violations = check("0.10.0", &mirrors(&["1.0.0", "0.10.0", "0.10.0"]), &notes);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].contains(TAURI_CONF));
    }

    #[test]
    fn a_stale_shell_identity_names_its_file() {
        let notes = vec!["1.0.0-alpha.6".to_string()];
        let violations = check(
            "1.0.0-alpha.6",
            &mirrors(&["1.0.0-alpha.6", "1.0.0-alpha.6", "1.0.0-alpha.5"]),
            &notes,
        );
        assert_eq!(violations.len(), 1);
        assert!(violations[0].contains(SHELL_PACKAGE_JSON));
    }

    #[test]
    fn missing_notes_fails() {
        let violations = check(
            "1.0.0",
            &mirrors(&["1.0.0", "1.0.0", "1.0.0"]),
            &["0.10.0".to_string()],
        );
        assert!(violations.iter().any(|v| v.contains("1.0.0.md is missing")));
    }

    #[test]
    fn newer_notes_fails() {
        let violations = check(
            "0.10.0",
            &mirrors(&["0.10.0", "0.10.0", "0.10.0"]),
            &["1.0.0".to_string()],
        );
        assert!(violations.iter().any(|v| v.contains("1.0.0.md are newer")));
    }

    #[test]
    fn a_manifest_table_reads_only_its_own_version() {
        let manifest = "[package]\nname = \"x\"\nversion = \"1.2.3\"\nrust-version = \"1.94\"\n\n\
                        [dependencies]\nwindows = { version = \"0.101\" }\n";
        assert_eq!(
            table_version(manifest, "[package]").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(table_version(manifest, "[workspace.package]"), None);
    }

    #[test]
    fn a_json_version_reads_the_first_key() {
        let json = "{\n  \"name\": \"x\",\n  \"version\": \"1.2.3\"\n}\n";
        assert_eq!(json_version(json).as_deref(), Some("1.2.3"));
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
        let alpha = "1.0.0-alpha.4";
        assert!(check(alpha, &mirrors(&[alpha, alpha, alpha]), &notes).is_empty());
    }
}
