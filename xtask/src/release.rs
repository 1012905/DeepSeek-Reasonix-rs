//! Release bookkeeping gate (audit B7).
//!
//! `cargo xtask release` checks that the release identities of each frontend
//! line agree. Two lines are validated independently and never against each
//! other: `studio` (the kernel `[workspace.package] version` in `Cargo.toml`,
//! the versions the Tauri shell carries, the pins the live-sidecar workflow
//! dispatches on, the prehash manifest that leg resolves against, and the
//! notes under `release-notes/studio/`) and `tui` (the terminal
//! `[workspace.package] version` in `TUI/rikka/Cargo.toml` and the notes under
//! `release-notes/tui/`). A line whose manifest is not in this tree
//! carries no version and is not checked; every violation names its line. This
//! gate never tags a release or creates a GitHub release.

use std::cmp::Ordering;
use std::fmt;
use std::fs;
use std::path::Path;
use std::process::ExitCode;

use crate::manifest::repo_root;

const STUDIO: &str = "studio";
const TUI: &str = "tui";

const STUDIO_CARGO_TOML: &str = "Cargo.toml";
const TUI_CARGO_TOML: &str = "TUI/rikka/Cargo.toml";
const TAURI_CONF: &str = "GUI/desktop-tauri/src-tauri/tauri.conf.json";
const SHELL_CARGO_TOML: &str = "GUI/desktop-tauri/src-tauri/Cargo.toml";
const SHELL_PACKAGE_JSON: &str = "GUI/desktop-tauri/package.json";
const NOTES_ROOT: &str = "release-notes";
/// The live-sidecar workflow, whose two release pins belong to this line.
const SIDECAR_WORKFLOW: &str = ".github/workflows/studio-live-published-sidecar.yml";
/// How a Studio release tag spells the line's version.
const STUDIO_TAG_PREFIX: &str = "studio-v";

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
    /// The live-sidecar workflow's text, whose pins name this line's release tag.
    pub sidecar: Option<&'a str>,
    /// The prehash manifest's text, whose entries must carry this line's tag.
    pub prehash: Option<&'a str>,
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

    if let Some(workflow) = line.sidecar {
        violations.extend(
            check_pins(workflow, version)
                .into_iter()
                .map(|drift| format!("{name}: {drift}")),
        );
    }

    if let Some(manifest) = line.prehash {
        violations.extend(
            check_prehash(manifest, version)
                .into_iter()
                .map(|drift| format!("{name}: {drift}")),
        );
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

/// Where the live-sidecar workflow pins the Studio release whose published pair
/// it verifies: two sites, because a scheduled run reads neither `inputs.tag`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinSite {
    /// The tag a hand-dispatched run gets when nobody types one.
    DispatchDefault,
    /// The tag the weekly scheduled run gets, since `inputs` is empty there.
    ScheduledFallback,
}

/// Ordered, so a run that drifted on both names both rather than the first only.
const PIN_SITES: [PinSite; 2] = [PinSite::DispatchDefault, PinSite::ScheduledFallback];

/// How one sidecar pin differs from the release the line carries.
#[derive(Debug, PartialEq, Eq)]
pub enum PinDrift {
    /// The site names another release, so a bump left it behind.
    Stale {
        site: PinSite,
        line: usize,
        pinned: String,
        expected: String,
    },
    /// The site is gone: the workflow no longer pins a tag where it did.
    Absent { site: PinSite },
    /// The site is there but no longer carries a tag in the read shape.
    Unreadable {
        site: PinSite,
        line: usize,
        value: String,
    },
}

impl PinSite {
    /// The YAML path the pin resolves under. `*` is the job name, which this
    /// gate has no reason to freeze.
    fn pattern(self) -> &'static [&'static str] {
        match self {
            PinSite::DispatchDefault => &["on", "workflow_dispatch", "inputs", "tag", "default"],
            PinSite::ScheduledFallback => &["jobs", "*", "env", "STUDIO_TAG"],
        }
    }

    /// The site as a failure names it.
    fn label(self) -> &'static str {
        match self {
            PinSite::DispatchDefault => "on.workflow_dispatch.inputs.tag.default",
            PinSite::ScheduledFallback => "jobs.<job>.env.STUDIO_TAG fallback",
        }
    }

    /// The tag the leaf pins, or `None` when it no longer carries one in the
    /// shape this workflow is written in.
    fn pin(self, value: &str) -> Option<String> {
        match self {
            PinSite::DispatchDefault => quoted(value).map(str::to_string),
            PinSite::ScheduledFallback => expression_fallback(value, "inputs.tag"),
        }
    }
}

impl fmt::Display for PinDrift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PinDrift::Stale {
                site,
                line,
                pinned,
                expected,
            } => write!(
                f,
                "{SIDECAR_WORKFLOW}:{line} {} pins \"{pinned}\", expected \"{expected}\"",
                site.label()
            ),
            PinDrift::Absent { site } => write!(
                f,
                "{SIDECAR_WORKFLOW} carries no {} pin to read",
                site.label()
            ),
            PinDrift::Unreadable { site, line, value } => write!(
                f,
                "{SIDECAR_WORKFLOW}:{line} {} holds {value:?}, not a pinned tag",
                site.label()
            ),
        }
    }
}

/// The sidecar pins that do not name this line's release tag, which is what
/// lets a weekly run verify a superseded release while reporting green.
pub fn check_pins(workflow: &str, version: &str) -> Vec<PinDrift> {
    let expected = format!("{STUDIO_TAG_PREFIX}{version}");
    let leaves = yaml_leaves(workflow);
    PIN_SITES
        .iter()
        .filter_map(|site| {
            let site = *site;
            let Some(leaf) = leaves
                .iter()
                .find(|leaf| path_matches(&leaf.path, site.pattern()))
            else {
                return Some(PinDrift::Absent { site });
            };
            match site.pin(leaf.value) {
                Some(pinned) if pinned == expected => None,
                Some(pinned) => Some(PinDrift::Stale {
                    site,
                    line: leaf.line,
                    pinned,
                    expected: expected.clone(),
                }),
                None => Some(PinDrift::Unreadable {
                    site,
                    line: leaf.line,
                    value: leaf.value.to_string(),
                }),
            }
        })
        .collect()
}

/// The live-sidecar leg's prehash manifest: each published digest keyed to the release
/// tag it was measured from, so an entry is a release-line identity, not a constant.
const PUBLISHED_SC: &str = "Core/crates/serve/testdata/minisig/published-sc.json";
/// The asset the leg downloads for the prehash check. An entry measuring another file
/// leaves the leg comparing a digest to bytes it never fetched.
const BOOTSTRAP_ASSET: &str = "ReasonixStudio-windows-amd64-bootstrap.exe";
/// The key an entry carries in place of a digest it cannot hold yet: the tag it sits
/// under, so a marker is a self-named declaration and not a flag that outlives its cut.
const PENDING_KEY: &str = "pending_publish";

/// How the published-prehash manifest falls behind the release the line pins.
#[derive(Debug, PartialEq, Eq)]
pub enum ScDrift {
    /// No entry names this release: the pin moved and the fixture stayed behind.
    Absent { tag: String },
    /// The entry measures a different asset than the leg binds.
    Stale { tag: String, asset: String },
    /// The entry is there, but a field it must carry is missing or malformed.
    Malformed { tag: String, field: &'static str },
    /// An entry still declares its digest owed for a release this line no longer carries.
    PendingSuperseded { tag: String },
    /// One entry declares itself pending and carries a digest beside the declaration.
    PendingWithDigest { tag: String },
}

impl fmt::Display for ScDrift {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScDrift::Absent { tag } => {
                write!(f, "{PUBLISHED_SC} carries no prehash entry for \"{tag}\"")
            }
            ScDrift::Stale { tag, asset } => write!(
                f,
                "{PUBLISHED_SC} entry \"{tag}\" measures {asset}, not the bootstrap the leg binds"
            ),
            ScDrift::Malformed { tag, field } => {
                write!(
                    f,
                    "{PUBLISHED_SC} entry \"{tag}\" carries no usable {field}"
                )
            }
            ScDrift::PendingSuperseded { tag } => write!(
                f,
                "{PUBLISHED_SC} entry \"{tag}\" declares {PENDING_KEY} for a release this line does not carry"
            ),
            ScDrift::PendingWithDigest { tag } => write!(
                f,
                "{PUBLISHED_SC} entry \"{tag}\" declares {PENDING_KEY} beside a digest: one entry, one state"
            ),
        }
    }
}

/// The manifest findings for one line version: an entry keyed to `studio-v<version>`,
/// recording the asset the leg downloads and 128 lowercase hex characters, or declaring
/// that digest owed. Read with no network, so the drift a live download would catch is
/// caught in every PR instead.
pub fn check_prehash(manifest: &str, version: &str) -> Vec<ScDrift> {
    let tag = format!("{STUDIO_TAG_PREFIX}{version}");
    let mut drift = pending_outside_the_cut(manifest, &tag);
    let Some(entry) = json_object(manifest, &tag) else {
        drift.push(ScDrift::Absent { tag });
        return drift;
    };
    match json_field(&entry, "asset") {
        Some(asset) if asset == BOOTSTRAP_ASSET => {}
        Some(asset) => drift.push(ScDrift::Stale {
            tag: tag.clone(),
            asset,
        }),
        None => drift.push(ScDrift::Malformed {
            tag: tag.clone(),
            field: "asset",
        }),
    }
    let pending = declares_pending(&entry, &tag);
    match (pending, json_field(&entry, "blake2b_512_hex")) {
        (true, Some(_)) => drift.push(ScDrift::PendingWithDigest { tag }),
        (true, None) => {}
        (false, Some(hex)) if is_prehash_hex(&hex) => {}
        (false, _) => drift.push(ScDrift::Malformed {
            tag,
            field: "blake2b_512_hex",
        }),
    }
    drift
}

/// Whether one entry declares its digest owed for `tag`. The marker is a string naming
/// the entry it sits under, so a boolean or a borrowed tag reads as no declaration.
fn declares_pending(entry: &[String], tag: &str) -> bool {
    json_field(entry, PENDING_KEY).is_some_and(|marker| marker == tag)
}

/// Entries that still declare a pending digest after the line moved past them. The cut
/// advances at each bump, so a marker nobody replaces fails the bump that follows it.
fn pending_outside_the_cut(manifest: &str, cut: &str) -> Vec<ScDrift> {
    let Some(entries) = json_object(manifest, "entries") else {
        return Vec::new();
    };
    entry_tags(&entries)
        .filter(|tag| *tag != cut)
        .filter(|tag| json_object(manifest, tag).is_some_and(|entry| declares_pending(&entry, tag)))
        .map(|tag| ScDrift::PendingSuperseded {
            tag: tag.to_string(),
        })
        .collect()
}

/// The keys of an `entries` block, taken from the lines that open an object, so no entry
/// hides in a block the check never reads.
fn entry_tags(entries: &[String]) -> impl Iterator<Item = &str> {
    entries
        .iter()
        .filter(|line| line.ends_with('{'))
        .filter_map(|line| quoted(line.split_once(':')?.0.trim()))
}

/// Whether the studio line is clean only because its own entry declares the digest owed.
fn pending_acceptance(manifest: &str, version: &str) -> bool {
    if !check_prehash(manifest, version).is_empty() {
        return false;
    }
    let tag = format!("{STUDIO_TAG_PREFIX}{version}");
    json_object(manifest, &tag).is_some_and(|entry| declares_pending(&entry, &tag))
}

/// The terminal line a pending acceptance owes: a gate that passes without naming the
/// digest it left unwritten reads the same as a gate that never ran.
fn owed_digest_note(version: &str) -> String {
    format!(
        "xtask release: {STUDIO_TAG_PREFIX}{version} is declared pending in {PUBLISHED_SC}; \
         its blake2b_512_hex is owed after the release publishes"
    )
}

/// The terminal lines for a check that came out clean, one per line, plus the owed digest
/// a pending acceptance has to say out loud.
pub fn success_reports(lines: &[Line<'_>]) -> Vec<String> {
    let mut reports = Vec::new();
    for line in lines {
        let Some(version) = line.version else {
            reports.push(format!(
                "xtask release: line {} is not in this tree, nothing to check",
                line.name
            ));
            continue;
        };
        reports.push(format!(
            "xtask release: line {} OK (version {version}, {} mirrors, {NOTES_ROOT}/{}/{}.md)",
            line.name,
            line.mirrors.len(),
            line.name,
            version
        ));
        if let Some(manifest) = line.prehash
            && pending_acceptance(manifest, version)
        {
            reports.push(owed_digest_note(version));
        }
    }
    reports
}

/// A BLAKE2b-512 prehash in the form the manifest and the leg both read: 128
/// lowercase hex characters, so an uppercase or short value is drift, not a typo.
fn is_prehash_hex(hex: &str) -> bool {
    hex.len() == 128
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// The body lines of the `"key": { … }` object a JSON document holds. Brace depth is
/// tracked so a nested object cannot close the block early, and a scalar under the key
/// opens none, so a namesake string cannot answer for an entry. A block never closed is
/// no block: the caller reports it as absent rather than reading a partial entry.
fn json_object(text: &str, key: &str) -> Option<Vec<String>> {
    let opener = format!("\"{key}\":");
    let lines: Vec<&str> = text.lines().map(str::trim).collect();
    let at = lines
        .iter()
        .position(|line| line.starts_with(&opener) && line.ends_with('{'))?;
    let mut body = Vec::new();
    let mut depth = 1usize;
    for line in &lines[at + 1..] {
        let opens = line.matches('{').count();
        let closes = line.matches('}').count();
        depth += opens;
        depth = depth.saturating_sub(closes);
        if depth == 0 {
            return Some(body);
        }
        if opens > 0 || closes == 0 {
            body.push(line.to_string());
        }
    }
    None
}

/// The string one object block assigns to `key` on its own line.
fn json_field(block: &[String], key: &str) -> Option<String> {
    let key = format!("\"{key}\"");
    block.iter().find_map(|line| quoted_value(line, &key))
}

/// One block-mapping leaf: the path it resolves under, its 1-based line, its raw value.
struct Leaf<'a> {
    path: Vec<&'a str>,
    line: usize,
    value: &'a str,
}

/// The mapping leaves of a YAML document, each carrying its own path. Indentation
/// builds the path, so a key answers only for its node, never for a namesake.
fn yaml_leaves(yaml: &str) -> Vec<Leaf<'_>> {
    let mut leaves = Vec::new();
    let mut parents: Vec<(usize, &str)> = Vec::new();
    for (index, raw) in yaml.lines().enumerate() {
        let Some((indent, key, value)) = yaml_entry(raw) else {
            continue;
        };
        while parents.last().is_some_and(|(at, _)| *at >= indent) {
            parents.pop();
        }
        if value.is_empty() {
            parents.push((indent, key));
            continue;
        }
        let mut path = parents.iter().map(|(_, key)| *key).collect::<Vec<_>>();
        path.push(key);
        leaves.push(Leaf {
            path,
            line: index + 1,
            value,
        });
    }
    leaves
}

/// The `key: value` of one YAML line: its content column, and `None` for blank
/// lines, comments, and any value that is not a separate scalar.
fn yaml_entry(raw: &str) -> Option<(usize, &str, &str)> {
    let trimmed = raw.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let mut indent = raw.len() - trimmed.len();
    let mut body = trimmed;
    if let Some(item) = body.strip_prefix("- ") {
        indent += 2;
        body = item.trim_start();
    }
    let (key, value) = body.split_once(':')?;
    let key = key.trim();
    if key.is_empty() || (!value.is_empty() && !value.starts_with(' ')) {
        return None;
    }
    Some((indent, key, value.trim()))
}

/// Whether one leaf path resolves under `pattern`, where `*` names any segment.
fn path_matches(path: &[&str], pattern: &[&str]) -> bool {
    path.len() == pattern.len()
        && path
            .iter()
            .zip(pattern)
            .all(|(have, want)| *want == "*" || have == want)
}

/// The text one pair of matching quotes wraps, when the value is a quoted scalar.
fn quoted(value: &str) -> Option<&str> {
    let open = *value.as_bytes().first()?;
    if open != b'"' && open != b'\'' {
        return None;
    }
    let close = value[1..].find(open as char)?;
    Some(&value[1..1 + close])
}

/// The tag an `inputs.<name> || '<tag>'` expression falls back to. The left side
/// is checked because a fallback over anything else is not this release's pin.
fn expression_fallback(value: &str, input: &str) -> Option<String> {
    let inner = value.trim().strip_prefix("${{")?.strip_suffix("}}")?.trim();
    let (left, right) = inner.split_once("||")?;
    if left.trim() != input {
        return None;
    }
    quoted(right.trim()).map(str::to_string)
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

    let (
        Some(studio_manifest),
        Some(tauri_conf),
        Some(shell_toml),
        Some(shell_json),
        Some(sidecar),
        Some(prehash),
    ) = (
        read_at(&root, STUDIO_CARGO_TOML),
        read_at(&root, TAURI_CONF),
        read_at(&root, SHELL_CARGO_TOML),
        read_at(&root, SHELL_PACKAGE_JSON),
        read_at(&root, SIDECAR_WORKFLOW),
        read_at(&root, PUBLISHED_SC),
    )
    else {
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
            sidecar: Some(&sidecar),
            prehash: Some(&prehash),
        },
        Line {
            name: TUI,
            version: tui_version.as_deref(),
            mirrors: &[],
            notes: &tui_notes,
            sidecar: None,
            prehash: None,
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

    for report in success_reports(&lines) {
        println!("{report}");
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
            sidecar: None,
            prehash: None,
        }
    }

    /// The studio line as `run` builds it: with the sidecar workflow in front of it.
    fn studio_pinned<'a>(
        version: &'a str,
        mirrors: &'a [(&'a str, &'a str)],
        notes: &'a [String],
        workflow: &'a str,
    ) -> Line<'a> {
        Line {
            sidecar: Some(workflow),
            ..studio(version, mirrors, notes)
        }
    }

    fn tui<'a>(version: Option<&'a str>, notes: &'a [String]) -> Line<'a> {
        Line {
            name: TUI,
            version,
            mirrors: &[],
            notes,
            sidecar: None,
            prehash: None,
        }
    }

    /// The two pin sites at the indentation the live-sidecar workflow uses.
    fn sidecar_raw(default_line: &str, tag_line: &str) -> String {
        format!(
            "on:\n  workflow_dispatch:\n    inputs:\n      tag:\n{default_line}\n\
             jobs:\n  live-leg:\n    env:\n{tag_line}\n"
        )
    }

    /// The two pin sites as the workflow writes them for one release.
    fn sidecar(pinned: &str, fallback: &str) -> String {
        sidecar_raw(
            &format!("        default: \"{pinned}\""),
            &format!("      STUDIO_TAG: ${{{{ inputs.tag || '{fallback}' }}}}"),
        )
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

    #[test]
    fn a_pin_that_names_the_line_version_passes() {
        let workflow = sidecar("studio-v1.0.0-alpha.8", "studio-v1.0.0-alpha.8");
        assert!(check_pins(&workflow, "1.0.0-alpha.8").is_empty());
        let m = mirrors(&["1.0.0-alpha.8", "1.0.0-alpha.8", "1.0.0-alpha.8"]);
        let notes = vec!["1.0.0-alpha.8".to_string()];
        assert!(check(&[studio_pinned("1.0.0-alpha.8", &m, &notes, &workflow)]).is_empty());
    }

    #[test]
    fn a_pin_left_behind_a_bump_fails_at_both_sites() {
        let workflow = sidecar("studio-v1.0.0-alpha.7", "studio-v1.0.0-alpha.7");
        let m = mirrors(&["1.0.0-alpha.8", "1.0.0-alpha.8", "1.0.0-alpha.8"]);
        let notes = vec!["1.0.0-alpha.8".to_string()];
        let violations = check(&[studio_pinned("1.0.0-alpha.8", &m, &notes, &workflow)]);
        assert_eq!(violations.len(), 2);
        for violation in &violations {
            assert!(violation.starts_with("studio: "), "{violation}");
            assert!(violation.contains(SIDECAR_WORKFLOW), "{violation}");
            assert!(
                violation.contains("expected \"studio-v1.0.0-alpha.8\""),
                "{violation}"
            );
        }
        assert!(violations.iter().any(|v| v.contains("inputs.tag.default")));
        assert!(violations.iter().any(|v| v.contains("STUDIO_TAG")));
    }

    #[test]
    fn a_drift_at_one_site_names_that_site_alone() {
        let workflow = sidecar("studio-v1.0.0-alpha.7", "studio-v1.0.0-alpha.8");
        let drift = check_pins(&workflow, "1.0.0-alpha.8");
        assert_eq!(drift.len(), 1);
        let PinDrift::Stale { site, pinned, .. } = &drift[0] else {
            panic!("expected a stale pin, got {drift:?}");
        };
        assert_eq!(*site, PinSite::DispatchDefault);
        assert_eq!(pinned, "studio-v1.0.0-alpha.7");
        let message = drift[0].to_string();
        assert!(message.contains("inputs.tag.default") && !message.contains("STUDIO_TAG"));
    }

    #[test]
    fn a_missing_site_fails_rather_than_passing_unread() {
        let workflow = sidecar_raw("        description: \"studio-v1.0.0-alpha.8\"", "");
        let drift = check_pins(&workflow, "1.0.0-alpha.8");
        assert_eq!(drift.len(), 2);
        assert!(drift.iter().all(|d| matches!(d, PinDrift::Absent { .. })));
        assert!(drift.iter().all(
            |d| d.to_string().contains("carries no ") && d.to_string().contains("pin to read")
        ));
    }

    #[test]
    fn a_namesake_key_under_another_node_does_not_answer() {
        // A `default:` carrying the right tag under a different input must not
        // satisfy the gate, or the lookup is a text search wearing a path.
        let workflow = sidecar_raw(
            "        default: \"studio-v1.0.0-alpha.8\"",
            "      STUDIO_NOTAG: studio-v1.0.0-alpha.8",
        )
        .replace("      tag:", "      platform:");
        let drift = check_pins(&workflow, "1.0.0-alpha.8");
        assert_eq!(drift.len(), 2, "{drift:?}");
        assert!(drift.iter().all(|d| matches!(d, PinDrift::Absent { .. })));
    }

    #[test]
    fn a_fallback_over_another_input_is_not_the_pin() {
        let workflow = sidecar_raw(
            "        default: \"studio-v1.0.0-alpha.8\"",
            "      STUDIO_TAG: ${{ inputs.platform || 'studio-v1.0.0-alpha.8' }}",
        );
        let drift = check_pins(&workflow, "1.0.0-alpha.8");
        assert_eq!(drift.len(), 1, "{drift:?}");
        let PinDrift::Unreadable { site, value, .. } = &drift[0] else {
            panic!("expected an unreadable pin, got {drift:?}");
        };
        assert_eq!(*site, PinSite::ScheduledFallback);
        assert!(drift[0].to_string().contains("not a pinned tag"), "{value}");
    }

    #[test]
    fn an_unquoted_dispatch_default_is_not_the_pin() {
        let workflow = sidecar_raw(
            "        default: studio-v1.0.0-alpha.8",
            "      STUDIO_TAG: ${{ inputs.tag || 'studio-v1.0.0-alpha.8' }}",
        );
        let drift = check_pins(&workflow, "1.0.0-alpha.8");
        assert!(
            matches!(
                &drift[..],
                [PinDrift::Unreadable {
                    site: PinSite::DispatchDefault,
                    ..
                }]
            ),
            "{drift:?}"
        );
    }

    #[test]
    fn a_pin_from_another_release_line_does_not_answer() {
        // The tag prefix is part of the identity: the terminal line's tag cannot
        // satisfy this one, and `cargo xtask release` never compares across.
        let workflow = sidecar("tui-v1.0.0-alpha.8", "tui-v1.0.0-alpha.8");
        let drift = check_pins(&workflow, "1.0.0-alpha.8");
        assert_eq!(drift.len(), 2, "{drift:?}");
        assert!(drift.iter().all(|d| matches!(d, PinDrift::Stale { .. })));
    }

    #[test]
    fn the_live_workflow_resolves_at_both_sites() {
        let text = include_str!("../../.github/workflows/studio-live-published-sidecar.yml");
        let lines: Vec<&str> = text.lines().collect();
        let leaves = yaml_leaves(text);
        for site in PIN_SITES {
            let leaf = leaves
                .iter()
                .find(|leaf| path_matches(&leaf.path, site.pattern()))
                .unwrap_or_else(|| panic!("{} is not a leaf path", site.label()));
            // The failure names a line that actually carries the site, which is
            // what makes a pinned-file report worth reading.
            assert!(
                lines[leaf.line - 1].contains(leaf.path.last().unwrap()),
                "{} names line {}",
                site.label(),
                leaf.line
            );
        }
    }

    /// A manifest in the shape the committed file writes, from `(tag, asset, digest)`.
    fn prehash(entries: &[(&str, &str, &str)]) -> String {
        let blocks: Vec<String> = entries
            .iter()
            .map(|(tag, asset, digest)| entry_block(tag, asset, Some(digest), None))
            .collect();
        manifest_of(&blocks)
    }

    /// The manifest the entries of one release line sit in.
    fn manifest_of(entries: &[String]) -> String {
        format!(
            "{{\n  \"schema\": \"reasonix-published-prehash-v1\",\n  \"entries\": {{\n{}\n  }}\n}}\n",
            entries.join(",\n")
        )
    }

    /// One entry block in each shape the reader can see: measured, declared owed, or
    /// both. `marker` is the declaration's value, so a test can name another tag or none.
    fn entry_block(tag: &str, asset: &str, digest: Option<&str>, marker: Option<&str>) -> String {
        let mut fields = vec![format!("      \"asset\": \"{asset}\"")];
        if let Some(digest) = digest {
            fields.push(format!("      \"blake2b_512_hex\": \"{digest}\""));
        }
        if let Some(marker) = marker {
            fields.push(format!("      \"{PENDING_KEY}\": \"{marker}\""));
        }
        format!("    \"{tag}\": {{\n{}\n    }}", fields.join(",\n"))
    }

    /// An entry that declares its own digest owed.
    fn pending(tag: &str, asset: &str) -> String {
        entry_block(tag, asset, None, Some(tag))
    }

    /// The whole line as `run` builds it once the identities agree.
    fn studio_manifest<'a>(version: &'a str, notes: &'a [String], manifest: &'a str) -> Line<'a> {
        Line {
            prehash: Some(manifest),
            ..studio(version, &[], notes)
        }
    }

    #[test]
    fn the_cut_can_declare_its_digest_owed() {
        let manifest = manifest_of(&[pending("studio-v1.0.0-alpha.9", BOOTSTRAP_ASSET)]);
        assert!(
            check_prehash(&manifest, "1.0.0-alpha.9").is_empty(),
            "the line's own release could not declare its digest owed"
        );
        // The declaration is the only thing keeping the digest rule off this entry.
        let unmarked = manifest.replace(&format!("\"{PENDING_KEY}\":"), "\"unused\":");
        let drift = check_prehash(&unmarked, "1.0.0-alpha.9");
        assert!(
            matches!(
                &drift[..],
                [ScDrift::Malformed {
                    field: "blake2b_512_hex",
                    ..
                }]
            ),
            "{drift:?}"
        );
    }

    #[test]
    fn a_marker_that_names_another_tag_declares_nothing() {
        let manifest = manifest_of(&[entry_block(
            "studio-v1.0.0-alpha.9",
            BOOTSTRAP_ASSET,
            None,
            Some("studio-v1.0.0-alpha.8"),
        )]);
        let drift = check_prehash(&manifest, "1.0.0-alpha.9");
        assert!(
            matches!(
                &drift[..],
                [ScDrift::Malformed {
                    field: "blake2b_512_hex",
                    ..
                }]
            ),
            "{drift:?}"
        );
    }

    #[test]
    fn a_marker_that_is_not_a_string_declares_nothing() {
        let manifest = manifest_of(&[pending("studio-v1.0.0-alpha.9", BOOTSTRAP_ASSET)]).replace(
            &format!("\"{PENDING_KEY}\": \"studio-v1.0.0-alpha.9\""),
            &format!("\"{PENDING_KEY}\": true"),
        );
        let drift = check_prehash(&manifest, "1.0.0-alpha.9");
        assert!(
            matches!(
                &drift[..],
                [ScDrift::Malformed {
                    field: "blake2b_512_hex",
                    ..
                }]
            ),
            "{drift:?}"
        );
    }

    #[test]
    fn a_forgotten_marker_fails_the_bump_that_supersedes_it() {
        let hex = digest('b');
        let manifest = manifest_of(&[
            pending("studio-v1.0.0-alpha.8", BOOTSTRAP_ASSET),
            entry_block("studio-v1.0.0-alpha.9", BOOTSTRAP_ASSET, Some(&hex), None),
        ]);
        let drift = check_prehash(&manifest, "1.0.0-alpha.9");
        assert_eq!(
            drift.len(),
            1,
            "the cut reads clean over a stale marker: {drift:?}"
        );
        assert_eq!(
            drift[0],
            ScDrift::PendingSuperseded {
                tag: "studio-v1.0.0-alpha.8".to_string(),
            }
        );
        let report = drift[0].to_string();
        assert!(
            report.contains(PUBLISHED_SC) && report.contains(PENDING_KEY),
            "{report}"
        );
    }

    #[test]
    fn every_entry_of_the_manifest_is_counted() {
        let hex = digest('c');
        let manifest = manifest_of(&[
            pending("studio-v1.0.0-alpha.7", BOOTSTRAP_ASSET),
            pending("studio-v1.0.0-alpha.8", BOOTSTRAP_ASSET),
            entry_block("studio-v1.0.0-alpha.9", BOOTSTRAP_ASSET, Some(&hex), None),
        ]);
        let drift = check_prehash(&manifest, "1.0.0-alpha.9");
        assert_eq!(
            drift.len(),
            2,
            "a marker hid in an entry the check never opened: {drift:?}"
        );
    }

    #[test]
    fn a_declaration_beside_a_digest_is_one_entry_in_two_states() {
        let hex = digest('a');
        let manifest = manifest_of(&[entry_block(
            "studio-v1.0.0-alpha.9",
            BOOTSTRAP_ASSET,
            Some(&hex),
            Some("studio-v1.0.0-alpha.9"),
        )]);
        let drift = check_prehash(&manifest, "1.0.0-alpha.9");
        assert_eq!(
            drift,
            vec![ScDrift::PendingWithDigest {
                tag: "studio-v1.0.0-alpha.9".to_string(),
            }]
        );
    }

    #[test]
    fn a_pending_entry_measuring_another_asset_is_stale() {
        let manifest = manifest_of(&[pending(
            "studio-v1.0.0-alpha.9",
            "ReasonixStudio-windows-amd64-installer.exe",
        )]);
        let drift = check_prehash(&manifest, "1.0.0-alpha.9");
        assert!(matches!(&drift[..], [ScDrift::Stale { .. }]), "{drift:?}");
    }

    #[test]
    fn a_marker_elsewhere_does_not_answer_for_a_missing_entry() {
        let manifest = manifest_of(&[pending("studio-v1.0.0-alpha.8", BOOTSTRAP_ASSET)]);
        let drift = check_prehash(&manifest, "1.0.0-alpha.9");
        assert!(
            matches!(
                &drift[..],
                [ScDrift::PendingSuperseded { .. }, ScDrift::Absent { .. }]
            ),
            "{drift:?}"
        );
    }

    #[test]
    fn a_declared_owed_digest_is_printed() {
        let version = "1.0.0-alpha.9";
        let notes = vec![version.to_string()];
        let manifest = manifest_of(&[pending("studio-v1.0.0-alpha.9", BOOTSTRAP_ASSET)]);
        let tui_notes: Vec<String> = vec![];
        let reports = success_reports(&[
            studio_manifest(version, &notes, &manifest),
            tui(None, &tui_notes),
        ]);
        assert_eq!(reports.len(), 3, "{reports:?}");
        assert!(reports[0].contains("line studio OK"), "{}", reports[0]);
        assert_eq!(
            reports[1],
            "xtask release: studio-v1.0.0-alpha.9 is declared pending in \
             Core/crates/serve/testdata/minisig/published-sc.json; its blake2b_512_hex is \
             owed after the release publishes"
        );
        assert_eq!(
            reports[2],
            "xtask release: line tui is not in this tree, nothing to check"
        );
    }

    #[test]
    fn a_measured_digest_owes_no_line() {
        let version = "1.0.0-alpha.9";
        let notes = vec![version.to_string()];
        let manifest = prehash(&[("studio-v1.0.0-alpha.9", BOOTSTRAP_ASSET, &digest('a'))]);
        let reports = success_reports(&[studio_manifest(version, &notes, &manifest)]);
        assert_eq!(reports.len(), 1, "{reports:?}");
    }

    /// The committed cut is in one state, mirroring `check_prehash`: measured, so the
    /// run prints no owed digest, or declared pending, so it prints the owed line and
    /// carries no digest. A bump that changes which one prints arrives with this change.
    #[test]
    fn the_committed_manifest_declares_one_state() {
        let manifest = include_str!("../../Core/crates/serve/testdata/minisig/published-sc.json");
        let version = table_version(include_str!("../../Cargo.toml"), "[workspace.package]")
            .expect("the kernel workspace states its version");
        let tag = format!("{STUDIO_TAG_PREFIX}{version}");
        let entry = json_object(manifest, &tag).expect("the committed manifest carries the cut");
        let digest = json_field(&entry, "blake2b_512_hex");
        let notes = vec![version.clone()];
        let reports = success_reports(&[studio_manifest(&version, &notes, manifest)]);
        assert!(reports[0].contains("line studio OK"), "{}", reports[0]);
        if declares_pending(&entry, &tag) {
            assert!(digest.is_none(), "{tag} declares pending beside a digest");
            assert_eq!(reports.len(), 2, "{reports:?}");
            assert_eq!(reports[1], owed_digest_note(&version), "{reports:?}");
        } else {
            let hex = digest.unwrap_or_else(|| panic!("{tag} is in neither state"));
            assert!(is_prehash_hex(&hex), "{tag} carries a malformed digest");
            assert_eq!(reports.len(), 1, "{reports:?}");
        }
    }

    /// A whole BLAKE2b-512 digest in the recorded form, so each test varies one
    /// property of it rather than carrying a 128-character literal.
    fn digest(byte: char) -> String {
        byte.to_string().repeat(128)
    }

    #[test]
    fn the_pinned_release_with_its_own_digest_passes() {
        let manifest = prehash(&[("studio-v1.0.0-alpha.8", BOOTSTRAP_ASSET, &digest('a'))]);
        assert!(check_prehash(&manifest, "1.0.0-alpha.8").is_empty());
    }

    #[test]
    fn a_bump_that_left_the_manifest_behind_fails_as_absent() {
        let manifest = prehash(&[("studio-v1.0.0-alpha.7", BOOTSTRAP_ASSET, &digest('a'))]);
        let m = mirrors(&["1.0.0-alpha.8", "1.0.0-alpha.8", "1.0.0-alpha.8"]);
        let notes = vec!["1.0.0-alpha.8".to_string()];
        let line = Line {
            prehash: Some(&manifest),
            ..studio("1.0.0-alpha.8", &m, &notes)
        };
        let violations = check(&[line]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        let report = &violations[0];
        assert!(report.starts_with("studio: "), "{report}");
        assert!(report.contains(PUBLISHED_SC), "{report}");
        assert!(
            report.contains("no prehash entry for \"studio-v1.0.0-alpha.8\""),
            "{report}"
        );
    }

    #[test]
    fn an_entry_measuring_another_asset_is_stale() {
        let manifest = prehash(&[(
            "studio-v1.0.0-alpha.8",
            "ReasonixStudio-windows-amd64-installer.exe",
            &digest('a'),
        )]);
        let drift = check_prehash(&manifest, "1.0.0-alpha.8");
        assert!(
            matches!(&drift[..], [ScDrift::Stale { asset, .. }]
                if asset.ends_with("installer.exe")),
            "{drift:?}"
        );
    }

    #[test]
    fn a_value_that_is_not_a_prehash_is_malformed() {
        // Uppercase, short and absent all fail: the leg reads 128 lowercase hex.
        for bad in [digest('A'), "ab".repeat(63), String::new()] {
            let manifest = prehash(&[("studio-v1.0.0-alpha.8", BOOTSTRAP_ASSET, &bad)]);
            let drift = check_prehash(&manifest, "1.0.0-alpha.8");
            assert!(
                matches!(
                    &drift[..],
                    [ScDrift::Malformed {
                        field: "blake2b_512_hex",
                        ..
                    }]
                ),
                "{bad:?} read as {drift:?}"
            );
        }
    }

    #[test]
    fn a_namesake_string_does_not_answer_for_an_entry() {
        // The tag appearing as a value elsewhere must not satisfy the gate, or the
        // lookup is a text search wearing a path.
        let manifest = prehash(&[("studio-v1.0.0-alpha.7", BOOTSTRAP_ASSET, &digest('a'))])
            .replace(
                "  \"entries\": {",
                "  \"withdrawn\": \"studio-v1.0.0-alpha.8\",",
            );
        let drift = check_prehash(&manifest, "1.0.0-alpha.8");
        assert!(matches!(&drift[..], [ScDrift::Absent { .. }]), "{drift:?}");
    }

    #[test]
    fn the_manifest_identity_belongs_to_the_studio_line_only() {
        // `run` mounts the manifest on the studio line: the terminal line versions
        // independently, and no `studio-v` entry judges its version.
        let notes = vec!["1.0.0-alpha.1".to_string()];
        assert!(check(&[tui(Some("1.0.0-alpha.1"), &notes)]).is_empty());
        let m = mirrors(&["1.0.0-alpha.8", "1.0.0-alpha.8", "1.0.0-alpha.8"]);
        let manifest = prehash(&[]);
        let pinned = vec!["1.0.0-alpha.8".to_string()];
        let scoped = Line {
            prehash: Some(&manifest),
            ..studio("1.0.0-alpha.8", &m, &pinned)
        };
        let violations = check(&[scoped, tui(Some("1.0.0-alpha.1"), &notes)]);
        assert_eq!(violations.len(), 1, "{violations:?}");
        assert!(violations[0].starts_with("studio: "), "{}", violations[0]);
    }

    /// Non-vacuity for the reader and the file: the gate resolves the committed
    /// manifest at the tag the committed workflow pins, and each entry measures a
    /// different release, so a repeated digest cannot pass as scoping.
    #[test]
    fn the_committed_manifest_scopes_the_pinned_release() {
        let manifest = include_str!("../../Core/crates/serve/testdata/minisig/published-sc.json");
        let workflow = include_str!("../../.github/workflows/studio-live-published-sidecar.yml");
        let leaf = yaml_leaves(workflow)
            .into_iter()
            .find(|leaf| path_matches(&leaf.path, PinSite::ScheduledFallback.pattern()))
            .expect("the leg pins STUDIO_TAG");
        let tag = PinSite::ScheduledFallback
            .pin(leaf.value)
            .expect("the pin reads as a tag");
        let version = tag.trim_start_matches(STUDIO_TAG_PREFIX);
        assert!(
            check_prehash(manifest, version).is_empty(),
            "the release the leg pins has no usable entry"
        );
        let entries = json_object(manifest, "entries").expect("the manifest records entries");
        let tags: Vec<&str> = entries
            .iter()
            .filter(|line| line.ends_with('{'))
            .filter_map(|line| quoted(line.split_once(':')?.0.trim()))
            .collect();
        assert!(tags.len() > 1, "one tag is scoping by name only: {tags:?}");
        assert!(tags.contains(&tag.as_str()), "{tags:?} omits {tag}");
        let digests: Vec<String> = tags
            .iter()
            .filter_map(|tag| json_field(&json_object(manifest, tag)?, "blake2b_512_hex"))
            .collect();
        let distinct: std::collections::BTreeSet<&String> = digests.iter().collect();
        assert_eq!(
            distinct.len(),
            digests.len(),
            "two tags measure one digest: {digests:?}"
        );
    }
}
