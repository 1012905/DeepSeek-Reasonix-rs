//! Release bookkeeping gate (audit B7).
//!
//! `cargo xtask release` checks that the release identities of each frontend
//! line agree. Two lines are validated independently and never against each
//! other: `studio` (the kernel `[workspace.package] version` in `Cargo.toml`,
//! the versions the Tauri shell carries, and the notes under
//! `release-notes/studio/`) and `tui` (the terminal `[workspace.package]
//! version` in `tui/rikka/Cargo.toml` and the notes under `release-notes/tui/`).
//! A line whose manifest is not in this tree carries no version and is not
//! checked; every violation names its line. This gate never tags a release or
//! creates a GitHub release.

use std::cmp::Ordering;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::manifest::repo_root;

const STUDIO: &str = "studio";
const TUI: &str = "tui";

const STUDIO_CARGO_TOML: &str = "Cargo.toml";
const TUI_CARGO_TOML: &str = "tui/rikka/Cargo.toml";
const TAURI_CONF: &str = "gui/desktop-tauri/src-tauri/tauri.conf.json";
const SHELL_CARGO_TOML: &str = "gui/desktop-tauri/src-tauri/Cargo.toml";
const SHELL_PACKAGE_JSON: &str = "gui/desktop-tauri/package.json";
const NOTES_ROOT: &str = "release-notes";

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

/// One release line, checked against its own version.
pub struct Line<'a> {
    /// Names the line on every violation and keys `release-notes/<name>`.
    pub name: &'a str,
    /// `None` when this tree does not carry the frontend, so it has no version.
    pub version: Option<&'a str>,
    /// The other identities, labelled by the file that carries them.
    pub mirrors: &'a [(&'a str, &'a str)],
    /// The `<semver>` stems of the note files in this line's own note directory.
    pub notes: &'a [String],
}

/// Pure check: return one message per drifted identity, each naming its line.
pub fn check(lines: &[Line<'_>]) -> Vec<String> {
    lines.iter().flat_map(check_line).collect()
}

fn check_line(line: &Line<'_>) -> Vec<String> {
    let Some(version) = line.version else {
        return Vec::new();
    };
    let name = line.name;
    let mut violations = Vec::new();

    for (file, mirror) in line.mirrors {
        if *mirror != version {
            violations.push(format!(
                "{name}: version {version} != {file} version {mirror}"
            ));
        }
    }

    if !line.notes.iter().any(|note| note == version) {
        violations.push(format!(
            "{name}: {NOTES_ROOT}/{name}/{version}.md is missing"
        ));
    }

    if parse_semver(version).is_none() {
        violations.push(format!("{name}: version {version} is not semver"));
        return violations;
    }
    for note in line.notes {
        if newer_than(note, version) == Some(true) {
            violations.push(format!(
                "{name}: release notes {note}.md are newer than the {name} version {version}"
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

/// The `.md` stems one directory level deep. Not recursive: `archive/` carries the
/// retired numbering, which would read as notes newer than the live line.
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

pub fn run(args: &[String]) -> ExitCode {
    match args {
        [] => {}
        other => {
            eprintln!("xtask release: unknown arguments: {}", other.join(" "));
            eprintln!("usage: cargo xtask release");
            return ExitCode::from(2);
        }
    }
    let root = repo_root();

    let (Some(studio_manifest), Some(tauri_conf), Some(shell_toml), Some(shell_json)) = (
        read_at(&root, STUDIO_CARGO_TOML),
        read_at(&root, TAURI_CONF),
        read_at(&root, SHELL_CARGO_TOML),
        read_at(&root, SHELL_PACKAGE_JSON),
    ) else {
        return ExitCode::FAILURE;
    };

    let Some(studio_version) = table_version(&studio_manifest, "[workspace.package]") else {
        eprintln!("xtask release: no version under [workspace.package] in {STUDIO_CARGO_TOML}");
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
    let studio_notes = note_stems(&root.join(NOTES_ROOT).join(STUDIO));

    // Presence-tracking: no manifest here means no terminal line to check; a
    // landed manifest missing its note or a mirror is ordinary drift and fails.
    let tui_manifest = match fs::read_to_string(root.join(TUI_CARGO_TOML)) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            eprintln!("xtask release: cannot read {TUI_CARGO_TOML}: {err}");
            return ExitCode::FAILURE;
        }
    };
    let mut tui_version = None;
    let mut tui_notes = Vec::new();
    if let Some(manifest) = tui_manifest.as_deref() {
        let Some(version) = table_version(manifest, "[workspace.package]") else {
            eprintln!("xtask release: no version under [workspace.package] in {TUI_CARGO_TOML}");
            return ExitCode::FAILURE;
        };
        tui_notes = note_stems(&root.join(NOTES_ROOT).join(TUI));
        tui_version = Some(version);
    }

    let lines = [
        Line {
            name: STUDIO,
            version: Some(studio_version.as_str()),
            mirrors: &mirrors,
            notes: &studio_notes,
        },
        Line {
            name: TUI,
            version: tui_version.as_deref(),
            mirrors: &[],
            notes: &tui_notes,
        },
    ];

    let violations = check(&lines);
    if !violations.is_empty() {
        for violation in &violations {
            eprintln!("xtask release: {violation}");
        }
        eprintln!(
            "xtask release: FAILED; align each line's manifest version, its mirrors and its notes"
        );
        return ExitCode::FAILURE;
    }

    for line in &lines {
        let Some(version) = line.version else {
            println!(
                "xtask release: line {} is not in this tree, nothing to check",
                line.name
            );
            continue;
        };
        println!(
            "xtask release: line {} OK (version {version}, {} mirrors, {NOTES_ROOT}/{}/{}.md)",
            line.name,
            line.mirrors.len(),
            line.name,
            version
        );
    }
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

    fn studio<'a>(
        version: &'a str,
        mirrors: &'a [(&'a str, &'a str)],
        notes: &'a [String],
    ) -> Line<'a> {
        Line {
            name: STUDIO,
            version: Some(version),
            mirrors,
            notes,
        }
    }

    fn tui<'a>(version: Option<&'a str>, notes: &'a [String]) -> Line<'a> {
        Line {
            name: TUI,
            version,
            mirrors: &[],
            notes,
        }
    }

    #[test]
    fn matching_identities_pass() {
        let m = mirrors(&["0.10.0", "0.10.0", "0.10.0"]);
        let notes = vec!["0.10.0".to_string(), "0.9.0".to_string()];
        assert!(check(&[studio("0.10.0", &m, &notes)]).is_empty());
    }

    #[test]
    fn version_mismatch_fails() {
        let m = mirrors(&["1.0.0", "0.10.0", "0.10.0"]);
        let notes = vec!["0.10.0".to_string()];
        let violations = check(&[studio("0.10.0", &m, &notes)]);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].contains(TAURI_CONF));
    }

    #[test]
    fn a_stale_shell_identity_names_its_file() {
        let m = mirrors(&["1.0.0-alpha.6", "1.0.0-alpha.6", "1.0.0-alpha.5"]);
        let notes = vec!["1.0.0-alpha.6".to_string()];
        let violations = check(&[studio("1.0.0-alpha.6", &m, &notes)]);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].contains(SHELL_PACKAGE_JSON));
    }

    #[test]
    fn missing_notes_fails() {
        let m = mirrors(&["1.0.0", "1.0.0", "1.0.0"]);
        let notes = vec!["0.10.0".to_string()];
        let violations = check(&[studio("1.0.0", &m, &notes)]);
        assert!(violations.iter().any(|v| v.contains("1.0.0.md is missing")));
    }

    #[test]
    fn newer_notes_fails() {
        let m = mirrors(&["0.10.0", "0.10.0", "0.10.0"]);
        let notes = vec!["1.0.0".to_string()];
        let violations = check(&[studio("0.10.0", &m, &notes)]);
        assert!(violations.iter().any(|v| v.contains("1.0.0.md are newer")));
    }

    #[test]
    fn a_line_without_its_manifest_is_not_checked() {
        let notes = vec!["1.0.0-alpha.1".to_string()];
        assert!(check(&[tui(None, &notes)]).is_empty());
        let violations = check(&[tui(Some("1.0.0-alpha.2"), &notes)]);
        assert_eq!(violations.len(), 1);
    }

    #[test]
    fn a_violation_names_the_line_that_drifted() {
        let notes = vec!["1.0.0-alpha.1".to_string()];
        let m = mirrors(&["1.0.0-alpha.6", "1.0.0-alpha.6", "1.0.0-alpha.6"]);
        let violations = check(&[
            studio("1.0.0-alpha.6", &m, &["1.0.0-alpha.6".to_string()]),
            tui(Some("1.0.0-alpha.2"), &notes),
        ]);
        assert_eq!(violations.len(), 1);
        assert!(violations[0].starts_with("tui: "));
        assert!(!violations[0].contains(STUDIO));
        assert!(violations[0].contains("release-notes/tui/1.0.0-alpha.2.md"));
    }

    #[test]
    fn a_note_is_judged_against_its_own_line_version() {
        let alpha_one = vec!["1.0.0-alpha.1".to_string()];
        let alpha_six = vec!["1.0.0-alpha.6".to_string()];
        let m = mirrors(&["1.0.0-alpha.6", "1.0.0-alpha.6", "1.0.0-alpha.6"]);
        // The terminal line opens at alpha.1: studio's higher number is neither
        // its floor nor its ceiling.
        assert!(
            check(&[
                studio("1.0.0-alpha.6", &m, &alpha_six),
                tui(Some("1.0.0-alpha.1"), &alpha_one)
            ])
            .is_empty()
        );
        let violations = check(&[tui(Some("1.0.0-alpha.1"), &alpha_six)]);
        assert!(
            violations
                .iter()
                .any(|v| v.starts_with("tui: ") && v.contains("1.0.0-alpha.6.md are newer"))
        );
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
    fn the_prerelease_helper_orders_both_lines() {
        assert_eq!(newer_than("1.0.0-alpha.1", "1.0.0-alpha.6"), Some(false));
        let notes = vec!["1.0.0-alpha.9".to_string(), "1.0.0-alpha.10".to_string()];
        // Ordering is numeric, not lexicographic, on either line's own scale.
        assert!(check(&[tui(Some("1.0.0-alpha.10"), &notes)]).is_empty());
        let violations = check(&[tui(Some("1.0.0-alpha.9"), &["1.0.0-alpha.10".to_string()])]);
        assert!(
            violations
                .iter()
                .any(|v| v.contains("1.0.0-alpha.10.md are newer"))
        );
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
        let m = mirrors(&[alpha, alpha, alpha]);
        assert!(check(&[studio(alpha, &m, &notes)]).is_empty());
    }

    #[test]
    fn a_positional_argument_is_a_typed_failure() {
        assert_eq!(run(&["1.0.0-alpha.6".to_string()]), ExitCode::from(2));
        assert_eq!(
            run(&["--line".to_string(), TUI.to_string()]),
            ExitCode::from(2)
        );
        assert_eq!(run(&["--check".to_string()]), ExitCode::from(2));
    }
}
